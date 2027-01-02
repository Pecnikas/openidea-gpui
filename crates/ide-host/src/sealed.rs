//! Keeps a large struct behind a trait object, so that `Send` and `Sync` of its owner are one step for the compiler.
//!
//! Not an abstraction and not for speed at run time: it is here for the time `cargo check` takes. rustc proves the
//! auto traits of a struct from its fields, and does not keep the proof between bodies that define an async block or a
//! closure. `Host`, `Project` and `PluginHost` have some sixty fields each, and almost every future of this crate holds
//! one: a proof took 20 ms (4 to 30 ms, by the struct), for each such body, once in the type check and once in the
//! borrow check. With the three as plain structs the check of this crate took 182 s, 131 s of it type check; sealed it
//! takes 51 s. A `dyn Hold<T>` is `Send + Sync` by its supertraits, and that `T` is both was checked where the box was
//! made.
//!
//! To measure it again (the last line is the total; make one of the three a plain struct to compare):
//! `RUSTC_BOOTSTRAP=1 CARGO_INCREMENTAL=0 cargo rustc -p ide-host --lib --profile check -- -Ztime-passes`
//!
//! The price is one virtual call for each access to a field: 1 ns.

/// Owns a `T`; its `Deref` gives the fields.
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

#[cfg(test)]
mod tests {
    use super::Sealed;

    struct Fields {
        name: String,
        count: u32,
    }

    #[test]
    fn gives_the_value_it_was_made_with_and_lets_its_owner_change_it() {
        let mut sealed = Sealed::new(Fields { name: "a".to_owned(), count: 1 });
        assert_eq!((sealed.name.as_str(), sealed.count), ("a", 1));
        sealed.count += 1;
        assert_eq!(sealed.count, 2);
    }

    #[test]
    fn the_sealed_structs_are_send_and_sync() {
        fn send_and_sync<T: Send + Sync>() {}
        send_and_sync::<crate::Host>();
        send_and_sync::<crate::Project>();
        send_and_sync::<crate::plugins::PluginHost>();
    }
}
