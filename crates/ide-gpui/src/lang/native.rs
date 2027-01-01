//! C, C++ and Swift: generation, tests, CMake and memory checkers.

pub mod cmake;
pub mod cppcode;
pub mod cppgen;
pub mod cpptests;
pub mod headersource;
pub mod sanitizers;
pub mod swift;
pub(crate) mod swiftsource;
pub mod swifttest;
pub mod valgrind;
