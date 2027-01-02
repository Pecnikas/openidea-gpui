//! Keeps a large struct behind a trait object, so that `Send` and `Sync` of its owner are one step for the compiler.
//!
//! rustc proves auto traits of a struct from its fields, and cannot keep the proof between bodies that define an
//! async block or a closure. `Host`, `Project` and `PluginHost` have some sixty fields each and are held by almost
//! every future of this crate, so each of those futures paid for the whole walk, twice: more than half of the crate's
//! check. A `dyn Hold<T>` is `Send + Sync` by its supertraits, and that `T` is both was checked where the box was made.

/// The fields of a sealed struct, as its `Deref` gives them.
///
/// Don't keep a `&T` from it across an `.await` (`let fields = &*host;`): the future would hold the fields' type, and
/// the proof is back. A reference to one field is fine.
pub(crate) struct Sealed<T: 'static>(Box<dyn Hold<T>>);

trait Hold<T>: Send + Sync {
    fn get(&self) -> &T;
    fn get_mut(&mut self) -> &mut T;
}

impl<T: Send + Sync> Hold<T> for T {
    fn get(&self) -> &T {
        self
    }

    fn get_mut(&mut self) -> &mut T {
        self
    }
}

impl<T: Send + Sync + 'static> Sealed<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(Box::new(value))
    }
}

impl<T> std::ops::Deref for Sealed<T> {
    type Target = T;

    fn deref(&self) -> &T {
        Hold::get(&*self.0)
    }
}

impl<T> std::ops::DerefMut for Sealed<T> {
    fn deref_mut(&mut self) -> &mut T {
        Hold::get_mut(&mut *self.0)
    }
}
