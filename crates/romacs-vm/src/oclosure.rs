use super::{Builder, Form, Name, Node, Primitive, Result, Value, Vm};

/// The argument exposed by `oclosure--fix-type` can be a bare lambda or
/// a function-quoted one. Leave all other expressions to ordinary expansion.
fn exposed_lambda(form: &Form) -> Option<(&Form, &[Form])> {
    let candidate = match form.list().ok()? {
        [Form::Sym(kind), inner] if kind == "function" => inner,
        _ => form,
    };
    match candidate.list().ok()? {
        [Form::Sym(kind), params, body @ ..] if kind == "lambda" && !body.is_empty() => Some((params, body)),
        _ => None,
    }
}

impl Vm {
    pub(super) fn oclosure_argument(&mut self, b: &mut Builder, node: Node<'_>) -> Result<usize> {
        let converted;
        let form = match node {
            Node::F(form) => form,
            Node::V(value) => {
                converted = self.expansion_form(value, 0)?;
                &converted
            }
        };
        if let Some((params, body)) = exposed_lambda(form) {
            return self.closure(b, params, body, false, true);
        }
        self.expr(b, form)
    }

    pub(super) fn lambda_with_metadata(
        &mut self, b: &mut Builder, args: &[Form], body: &[Node<'_>], exposed: bool,
    ) -> Result<usize> {
        let saved = self.mutator.keep_captures;
        self.mutator.keep_captures |= exposed;
        let result = self.lambda(b, args, body);
        self.mutator.keep_captures = saved;
        let result = result?;
        if exposed { self.expose_closure(b, args, body, result) } else { Ok(result) }
    }

    pub(super) fn expose_closure(
        &mut self, b: &mut Builder, args: &[Form], body: &[Node<'_>], result: usize,
    ) -> Result<usize> {
        let descriptors = b.capture_descriptors();
        let body = self.node_list_literal(body)?;
        let registers = [
            result,
            b.constant(self.literal(&Form::List(args.to_vec()))?),
            b.constant(body),
            b.constant(self.literal(&Form::List(descriptors))?),
            b.constant(Value::NIL),
            b.constant(Value::TRUE),
        ];
        Ok(b.native_call(Primitive::ClosureMetadata.value(), &registers))
    }
}

impl Builder {
    fn capture_descriptors(&self) -> Vec<Form> {
        // Number the captures in executable ABI order, then expose the newest
        // binding first. Equal registers keep their name order.
        let mut captures: Vec<_> = self.env.iter().collect();
        captures.sort_unstable_by_key(|&(name, _)| name);
        let mut order: Vec<_> = (0_i64..).zip(captures).collect();
        order.sort_unstable_by_key(|&(index, (_, binding))| (std::cmp::Reverse(binding.reg), index));
        order.into_iter().map(|(index, (name, _))| {
            let symbol = match name {
                Name::Source(name) => Form::Sym(name.clone()),
                Name::Generated(name) => Form::Generated(*name),
            };
            Form::Dotted(vec![symbol], Box::new(Form::Int(index)))
        }).collect()
    }
}
