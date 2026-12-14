use super::{HashTable, Test, Value, Weakness};

#[test]
fn collision_chains_unlink_head_middle_and_tail_then_reuse_slots_in_reverse() {
    let mut table = HashTable::new(Test::Eq, Weakness::None, 0);
    // Give each key the same hash to force collisions across resizes.
    for key in 0..10 {
        table.insert(Value::expect_fixnum(key), Value::NIL, 7, false);
    }
    for index in [9, 4, 0] {
        table.remove(index);
        assert_eq!(table.identity_slot(Value::expect_fixnum(index), 7), None);
    }
    table.rebuild();
    for index in [1, 2, 3, 5, 6, 7, 8] {
        assert_eq!(table.identity_slot(Value::expect_fixnum(index), 7), Some(index));
    }
    for (key, slot) in [(10, 0), (11, 4), (12, 9)] {
        let key = Value::expect_fixnum(key);
        table.insert(key, Value::TRUE, 7, false);
        assert_eq!(table.identity_slot(key, 7), Some(slot));
    }
    assert_eq!(table.count(), 10);
}
