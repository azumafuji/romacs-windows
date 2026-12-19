//! A timer pass keeps the queue as it stood at entry. Share its unchanged
//! subtrees with the live index: an edit copies one AVL path, and the pass
//! roots just two private vectors through the ordinary continuation registers.
//! Each subtree remembers its earliest untriggered timer. Equal nanoseconds
//! resolve in original list order, even after a timer changes its time.
use super::{Object, Value, Vm, deadline};

type Key = (i128, i64);

#[derive(Clone, Copy)]
struct Node {
    timer: Value,
    left: Value,
    right: Value,
    best: Value,
    height: i64,
    place: i64,
}

impl Vm {
    fn timer_node(&self, root: Value) -> Node {
        let Some(Object::Vector(fields)) = self.object_if(root) else { unreachable!("private timer node") };
        let (Some(height), Some(place)) = (fields[4].integer_value(), fields[5].integer_value()) else {
            unreachable!("private timer node metadata")
        };
        Node { timer: fields[0], left: fields[1], right: fields[2], best: fields[3], height, place }
    }

    fn height_of(&self, root: Value) -> i64 {
        if root == Value::NIL { 0 } else { self.timer_node(root).height }
    }

    pub(crate) fn timer_best(&self, root: Value) -> Value {
        if root == Value::NIL { Value::NIL } else { self.timer_node(root).best }
    }

    pub(crate) fn timer_nanos(&self, timer: Value) -> Option<i64> {
        let Object::Vector(fields) = self.object_if(timer)? else { return None };
        deadline(fields)
    }

    fn branch(&mut self, node: Node) -> Value {
        let Node { timer, left, right, place, .. } = node;
        let height = 1 + self.height_of(left).max(self.height_of(right));
        let best = [self.timer_best(left), timer, self.timer_best(right)].into_iter()
            .filter_map(|t| Some((t, self.timer_nanos(t)?)))
            .min_by_key(|&(_, nanos)| nanos).map_or(Value::NIL, |(t, _)| t);
        self.allocate_object(Object::Vector(vec![timer, left, right, best, Value::expect_fixnum(height), Value::expect_fixnum(place)]))
    }

    fn rotate_timer(&mut self, node: Node, leftward: bool) -> Value {
        if leftward {
            let right = self.timer_node(node.right);
            let left = self.branch(Node { right: right.left, ..node });
            self.branch(Node { left, ..right })
        } else {
            let left = self.timer_node(node.left);
            let right = self.branch(Node { left: left.right, ..node });
            self.branch(Node { right, ..left })
        }
    }

    fn balance_timer(&mut self, mut node: Node) -> Value {
        let diff = self.height_of(node.left) - self.height_of(node.right);
        if diff > 1 {
            let left = self.timer_node(node.left);
            if self.height_of(left.right) > self.height_of(left.left) {
                node.left = self.rotate_timer(left, true);
            }
            self.rotate_timer(node, false)
        } else if diff < -1 {
            let right = self.timer_node(node.right);
            if self.height_of(right.left) > self.height_of(right.right) {
                node.right = self.rotate_timer(right, false);
            }
            self.rotate_timer(node, true)
        } else {
            self.branch(node)
        }
    }

    fn detach_first(&mut self, root: Value) -> (Node, Value) {
        let mut node = self.timer_node(root);
        if node.left == Value::NIL { return (node, node.right); }
        let (first, rest) = self.detach_first(node.left);
        node.left = rest;
        (first, self.balance_timer(node))
    }

    pub(super) fn timer_change(&mut self, root: Value, key: Key, timer: Option<Value>) -> Value {
        if root == Value::NIL {
            let Some(timer) = timer else { return root };
            return self.branch(Node::new(timer, key.1));
        }
        let mut node = self.timer_node(root);
        let Some(time) = self.timer_time(node.timer) else { unreachable!("indexed deadline") };
        match key.cmp(&(time, node.place)) {
            std::cmp::Ordering::Less => node.left = self.timer_change(node.left, key, timer),
            std::cmp::Ordering::Greater => node.right = self.timer_change(node.right, key, timer),
            std::cmp::Ordering::Equal if timer.is_some() => return self.branch(node),
            std::cmp::Ordering::Equal => {
                if node.right == Value::NIL { return node.left; }
                let (first, right) = self.detach_first(node.right);
                node = Node { left: node.left, right, ..first };
            }
        }
        self.balance_timer(node)
    }

    pub(super) fn timer_before(&self, mut root: Value, time: i128) -> (Value, i64) {
        let (mut previous, mut place) = (Value::NIL, 0);
        while root != Value::NIL {
            let node = self.timer_node(root);
            let Some(at) = self.timer_time(node.timer) else { unreachable!("indexed deadline") };
            if at < time {
                previous = node.timer;
                root = node.right;
            } else {
                if at == time { place = node.place - 1; }
                root = node.left;
            }
        }
        (previous, place)
    }

    pub(super) fn timer_tree(&mut self, timers: &[Value], offset: usize) -> Value {
        if timers.is_empty() { return Value::NIL; }
        let mid = timers.len() / 2;
        let left = self.timer_tree(&timers[..mid], offset);
        let right = self.timer_tree(&timers[mid + 1..], offset + mid + 1);
        let Ok(place) = i64::try_from(offset + mid) else { unreachable!("list fits in memory") };
        self.branch(Node { left, right, ..Node::new(timers[mid], place) })
    }

    pub(super) fn refresh_best(&mut self, root: Value) -> Value {
        let mut node = self.timer_node(root);
        if self.timer_best(node.left) == node.best {
            node.left = self.refresh_best(node.left);
        } else if self.timer_best(node.right) == node.best {
            node.right = self.refresh_best(node.right);
        }
        self.branch(node)
    }

    pub(super) fn refresh_all(&mut self, root: Value, idle: bool) -> Value {
        if root == Value::NIL { return root; }
        let mut node = self.timer_node(root);
        self.watch_pass_timer(node.timer, idle);
        node.left = self.refresh_all(node.left, idle);
        node.right = self.refresh_all(node.right, idle);
        self.branch(node)
    }
}

impl Node {
    fn new(timer: Value, place: i64) -> Self {
        Self { timer, place, left: Value::NIL, right: Value::NIL, best: Value::NIL, height: 1 }
    }
}
