//! A weak pointer from a part back to its whole (`Host`, `PluginHost`), whose `Send` and `Sync` don't depend on the
//! whole's fields.
//!
//! `Host` owns the plugin host, which owns state that points back to both. The compiler proves `Send` and `Sync` of
//! such a cycle afresh in every async body that holds any of them, and cannot keep the result. A `Weak<T>` field asks
//! for that proof; a `BackRef<T>` asked for it once, where it was made.

use std::any::Any;
use std::marker::PhantomData;
use std::sync::{Arc, Weak};

pub(crate) struct BackRef<T> {
    target: Weak<dyn Any + Send + Sync>,
    // `fn() -> T` is `Send + Sync` whatever `T` is.
    of: PhantomData<fn() -> T>,
}

impl<T: Any + Send + Sync> BackRef<T> {
    pub(crate) fn new(target: &Arc<T>) -> Self {
        let target: Arc<dyn Any + Send + Sync> = target.clone();
        Self { target: Arc::downgrade(&target), of: PhantomData }
    }

    /// A reference to nothing.
    pub(crate) fn dangling() -> Self {
        Self { target: Weak::<()>::new(), of: PhantomData }
    }

    pub(crate) fn upgrade(&self) -> Option<Arc<T>> {
        self.target.upgrade()?.downcast().ok()
    }
}

impl<T> Clone for BackRef<T> {
    fn clone(&self) -> Self {
        Self { target: self.target.clone(), of: PhantomData }
    }
}

#[cfg(test)]
mod tests {
    use super::BackRef;
    use std::sync::Arc;

    #[test]
    fn upgrades_while_the_target_lives_and_not_after() {
        let target = Arc::new(7_u32);
        let back = BackRef::new(&target);
        assert_eq!(back.clone().upgrade().as_deref(), Some(&7));
        assert_eq!(Arc::strong_count(&target), 1);
        drop(target);
        assert!(back.upgrade().is_none());
        assert!(BackRef::<u32>::dangling().upgrade().is_none());
    }
}
