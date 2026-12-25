//! Averigua qué es cada cómic preguntando a fuentes públicas. De aquí solo salen el
//! título del cómic, el número y el año, o el nombre que deduzca de ellos la IA: nunca
//! mensajes, ni nombres de chats o de archivos.
//!
//! [`catalog`] identifica el número exacto y su portada; [`worker`] busca los demás
//! nombres y el argumento de las series, para poder encontrarlas.

pub mod alike;
pub mod catalog;
pub mod covers;
pub mod gcd;
pub mod inside;
pub mod leaf;
pub mod library;
pub mod net;
pub mod ocr;
pub mod pages;
mod sources;
mod worker;

pub use net::{Failure, Net, Web};
pub use worker::{Ask, start};
