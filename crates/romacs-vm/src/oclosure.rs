use super::{Builder, Form, Name, Node, Op, Primitive, Result, Vm};

impl Vm {
    pub(super) fn oclosure_argument(&mut self, b: &mut Builder, form: &Form) -> Result<usize> {
        let candidate = match form {
            Form::List(parts) if matches!(parts.first(), Some(Form::Sym(s)) if s == "function") && parts.len() == 2 => &parts[1],
            _ => form,
        };
        if let Form::List(parts) = candidate
            && matches!(parts.first(), Some(Form::Sym(s)) if s == "lambda")
            && parts.len() >= 3
        {
            return self.closure(b, &parts[1], &parts[2..], false, true);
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
        // Number the captures in executable ABI order, then expose the newest
        // binding first. Equal registers keep their name order.
        let mut captures: Vec<_> = b.env.iter().collect();
        captures.sort_unstable_by_key(|&(name, _)| name);
        let mut order: Vec<_> = (0_i64..).zip(captures).collect();
        order.sort_unstable_by_key(|&(index, (_, binding))| (std::cmp::Reverse(binding.reg), index));
        let descriptors = order.into_iter().map(|(index, (name, _))| {
            let symbol = match name {
                Name::Source(name) => Form::Sym(name.clone()),
                Name::Generated(name) => Form::Generated(*name),
            };
            Form::Dotted(vec![symbol], Box::new(Form::Int(index)))
        }).collect();
        let mut registers = vec![result];
        let body = self.node_list_literal(body)?;
        for form in [Some(Form::List(args.to_vec())), None, Some(Form::List(descriptors)), Some(Form::Sym("nil".into())), Some(Form::Sym("t".into()))] {
            let value = match form { Some(form) => self.literal(&form)?, None => body };
            let register = b.reg();
            b.emit(Op::Const(register, value));
            registers.push(register);
        }
        Ok(Self::native_call(b, Primitive::ClosureMetadata.value(), &registers))
    }
}
