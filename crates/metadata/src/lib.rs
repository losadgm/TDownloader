//! Averigua qué es cada cómic preguntando a fuentes públicas. De aquí solo salen el
//! título de la serie, el número y el año: nunca mensajes, ni nombres de chats o de
//! archivos.
//!
//! [`catalog`] identifica el número exacto y su portada; [`worker`] busca los demás
//! nombres y el argumento de las series, para poder encontrarlas.

pub mod catalog;
pub mod covers;
pub mod gcd;
pub mod net;
pub mod pages;
mod sources;
mod worker;

pub use net::{Failure, Net, Web};
pub use worker::{Ask, start};
