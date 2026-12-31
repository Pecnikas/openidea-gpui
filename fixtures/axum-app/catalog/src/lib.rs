//! The books of the library: routes of their own crate, which the program puts under `/api`.

mod books;

pub use books::router;
