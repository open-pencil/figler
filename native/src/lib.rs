#![allow(dead_code)]

#[rustfmt::skip]
include!("generated.rs");

mod effective;
mod kiwi_serde;
mod runtime;

rustler::init!("Elixir.Figler.Native.Module", load = load);
