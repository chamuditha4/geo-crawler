use serde_json::Value;
use std::sync::Arc;

/// An option that is either a plain value or a closure over the input item
/// (Python options documented as "value or fn(data)").
pub enum Dyn<T> {
    Value(T),
    Fn(Arc<dyn Fn(&Value) -> T + Send + Sync>),
}

impl<T: Clone> Dyn<T> {
    /// Resolve against the input item.
    pub fn resolve(&self, data: &Value) -> T {
        match self {
            Dyn::Value(v) => v.clone(),
            Dyn::Fn(f) => f(data),
        }
    }
    pub fn is_fn(&self) -> bool {
        matches!(self, Dyn::Fn(_))
    }
}

impl<T: Clone> Clone for Dyn<T> {
    fn clone(&self) -> Self {
        match self {
            Dyn::Value(v) => Dyn::Value(v.clone()),
            Dyn::Fn(f) => Dyn::Fn(f.clone()),
        }
    }
}

impl<T> Dyn<T> {
    pub fn from_fn(f: impl Fn(&Value) -> T + Send + Sync + 'static) -> Self {
        Dyn::Fn(Arc::new(f))
    }
}

impl From<usize> for Dyn<usize> {
    fn from(v: usize) -> Self {
        Dyn::Value(v)
    }
}
impl From<Value> for Dyn<Value> {
    fn from(v: Value) -> Self {
        Dyn::Value(v)
    }
}
