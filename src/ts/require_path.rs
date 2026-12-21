use std::collections::HashMap;

use oxc_ast::ast::{
    Argument, BindingIdentifier, BindingPattern, Expression, Program, VariableDeclaration,
    VariableDeclarationKind,
};
use oxc_ast_visit::{Visit, walk};
use oxc_syntax::operator::BinaryOperator;

#[derive(Debug, PartialEq, Eq)]
pub enum RequireArg {
    Followed(String),
    Fixed,
    Runtime,
}

#[derive(Default)]
pub struct Consts {
    bound: HashMap<String, usize>,
    known: HashMap<String, Known>,
}

struct Known {
    value: Option<Value>,
    fixed: bool,
}

impl Consts {
    pub fn of(program: &Program) -> Self {
        let mut counter = Counter::default();
        counter.visit_program(program);
        let mut consts = Self {
            bound: counter.0,
            known: HashMap::new(),
        };
        consts.visit_program(program);
        consts
    }

    pub fn require_arg(&self, arg: Option<&Argument>) -> RequireArg {
        let Some(expr) = arg.and_then(Argument::as_expression) else {
            return RequireArg::Runtime;
        };
        match self.eval(expr) {
            Some(value) => RequireArg::Followed(value.specifier()),
            None if self.fixed(expr) => RequireArg::Fixed,
            None => RequireArg::Runtime,
        }
    }

    fn unique(&self, name: &str) -> bool {
        self.bound.get(name) == Some(&1)
    }

    fn eval(&self, expr: &Expression) -> Option<Value> {
        match expr {
            Expression::StringLiteral(s) => Some(Value::Text(s.value.display().to_string())),
            Expression::TemplateLiteral(t) => {
                let mut value = Value::Text(String::new());
                for (i, quasi) in t.quasis.iter().enumerate() {
                    let text = quasi.value.cooked.as_ref()?.display().to_string();
                    value = value.concat(Value::Text(text))?;
                    if let Some(e) = t.expressions.get(i) {
                        value = value.concat(self.eval(e)?)?;
                    }
                }
                Some(value)
            }
            Expression::BinaryExpression(b) if b.operator == BinaryOperator::Addition => {
                self.eval(&b.left)?.concat(self.eval(&b.right)?)
            }
            Expression::ParenthesizedExpression(p) => self.eval(&p.expression),
            Expression::Identifier(id) => {
                let name = id.name.as_str();
                match self.known.get(name) {
                    Some(known) => known.value.clone(),
                    None if name == "__dirname" && !self.bound.contains_key(name) => {
                        Some(Value::Dir(String::new()))
                    }
                    None => None,
                }
            }
            Expression::CallExpression(call) => {
                let function = self.path_function(&call.callee)?;
                let args = call
                    .arguments
                    .iter()
                    .map(|a| self.eval(a.as_expression()?))
                    .collect::<Option<Vec<_>>>()?;
                match function {
                    "join" => join(args),
                    "resolve" => resolve(args),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn fixed(&self, expr: &Expression) -> bool {
        match expr {
            Expression::StringLiteral(_)
            | Expression::NumericLiteral(_)
            | Expression::BooleanLiteral(_) => true,
            Expression::TemplateLiteral(t) => t.expressions.iter().all(|e| self.fixed(e)),
            Expression::BinaryExpression(b) => self.fixed(&b.left) && self.fixed(&b.right),
            Expression::ParenthesizedExpression(p) => self.fixed(&p.expression),
            Expression::Identifier(id) => {
                let name = id.name.as_str();
                match self.known.get(name) {
                    Some(known) => known.fixed,
                    None => {
                        matches!(name, "__dirname" | "__filename") && !self.bound.contains_key(name)
                    }
                }
            }
            Expression::StaticMemberExpression(m) => self.fixed(&m.object),
            Expression::CallExpression(call) => {
                let known = self.path_function(&call.callee).is_some()
                    || self.is_global(&call.callee, "require")
                    || matches!(
                        &call.callee,
                        Expression::StaticMemberExpression(m)
                            if m.property.name == "resolve" && self.is_global(&m.object, "require")
                    );
                known
                    && call
                        .arguments
                        .iter()
                        .all(|a| a.as_expression().is_some_and(|e| self.fixed(e)))
            }
            _ => false,
        }
    }

    fn is_global(&self, expr: &Expression, name: &str) -> bool {
        matches!(expr, Expression::Identifier(id) if id.name == name)
            && !self.bound.contains_key(name)
    }

    fn path_function<'e>(&self, callee: &'e Expression) -> Option<&'e str> {
        let Expression::StaticMemberExpression(m) = callee else {
            return None;
        };
        let object = match &m.object {
            Expression::StaticMemberExpression(inner) if inner.property.name == "posix" => {
                &inner.object
            }
            object => object,
        };
        let on_path = matches!(object, Expression::Identifier(id) if id.name == "path")
            && self.bound.get("path").is_none_or(|&n| n == 1);
        on_path.then(|| m.property.name.as_str())
    }
}

impl<'a> Visit<'a> for Consts {
    fn visit_variable_declaration(&mut self, it: &VariableDeclaration<'a>) {
        walk::walk_variable_declaration(self, it);
        if it.kind != VariableDeclarationKind::Const {
            return;
        }
        for declarator in &it.declarations {
            let (BindingPattern::BindingIdentifier(id), Some(init)) =
                (&declarator.id, &declarator.init)
            else {
                continue;
            };
            let name = id.name.as_str();
            if self.unique(name) {
                let known = Known {
                    value: self.eval(init),
                    fixed: self.fixed(init),
                };
                self.known.insert(name.to_string(), known);
            }
        }
    }
}

#[derive(Default)]
struct Counter(HashMap<String, usize>);

impl<'a> Visit<'a> for Counter {
    fn visit_binding_identifier(&mut self, it: &BindingIdentifier<'a>) {
        *self.0.entry(it.name.as_str().to_string()).or_default() += 1;
    }
}

#[derive(Clone, Debug)]
enum Value {
    Text(String),
    Dir(String),
}

impl Value {
    fn concat(self, next: Value) -> Option<Value> {
        match (self, next) {
            (Value::Text(a), Value::Text(b)) => Some(Value::Text(a + &b)),
            (Value::Dir(d), Value::Text(t)) if t.is_empty() || t.starts_with('/') => {
                Some(Value::Dir(push(d, &t)))
            }
            (Value::Text(t), Value::Dir(d)) if t.is_empty() => Some(Value::Dir(d)),
            _ => None,
        }
    }

    fn specifier(self) -> String {
        match self {
            Value::Text(t) => t,
            Value::Dir(d) if d.is_empty() => ".".into(),
            Value::Dir(d) if d == ".." || d.starts_with("../") => d,
            Value::Dir(d) => format!("./{d}"),
        }
    }
}

fn push(dir: String, more: &str) -> String {
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for part in more.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

fn join(args: Vec<Value>) -> Option<Value> {
    let mut args = args.into_iter();
    match args.next()? {
        Value::Dir(mut dir) => {
            for arg in args {
                let Value::Text(t) = arg else { return None };
                dir = push(dir, &t);
            }
            Some(Value::Dir(dir))
        }
        Value::Text(first) => {
            let mut joined = first;
            for arg in args {
                let Value::Text(t) = arg else { return None };
                joined = format!("{joined}/{t}");
            }
            let absolute = joined.starts_with('/');
            let relative = push(String::new(), &joined);
            Some(Value::Text(if absolute {
                format!("/{relative}")
            } else if relative.is_empty() {
                ".".into()
            } else {
                relative
            }))
        }
    }
}

fn resolve(args: Vec<Value>) -> Option<Value> {
    let start = args.iter().rposition(|a| match a {
        Value::Dir(_) => true,
        Value::Text(t) => t.starts_with('/'),
    })?;
    let mut args = args.into_iter().skip(start);
    let Some(Value::Dir(mut dir)) = args.next() else {
        return None;
    };
    for arg in args {
        let Value::Text(t) = arg else { return None };
        dir = push(dir, &t);
    }
    Some(Value::Dir(dir))
}
