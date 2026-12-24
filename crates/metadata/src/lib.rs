//! Completa las fichas de las series preguntando a fuentes públicas. De aquí solo
//! sale el título de cada serie: nunca mensajes, nombres de chats ni de archivos.

pub mod net;
mod sources;
mod worker;

pub use net::{Failure, Net, Web};
pub use worker::{Ask, start};
