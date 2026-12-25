//! El Telegram con el que trabaja la aplicación: el de verdad o el de demostración.

use tdl_core::Message;

use crate::api::{
    ApiResult, ChatInfo, Chunks, Counts, History, Matches, Page, Shelf, SignIn, Telegram, Update,
};
use crate::real::{Real, RealDownload};
use crate::sim::{Sim, SimDownload};

pub enum Client {
    Real(Real),
    Demo(Sim),
}

pub enum Download {
    Real(RealDownload),
    Demo(SimDownload),
}

impl Chunks for Download {
    async fn next(&mut self) -> ApiResult<Option<Vec<u8>>> {
        match self {
            Self::Real(d) => d.next().await,
            Self::Demo(d) => d.next().await,
        }
    }

    fn seek(&mut self, offset: u64) {
        match self {
            Self::Real(d) => d.seek(offset),
            Self::Demo(d) => d.seek(offset),
        }
    }
}

macro_rules! either {
    ($self:ident, $c:ident => $call:expr) => {
        match $self {
            Client::Real($c) => $call.await,
            Client::Demo($c) => $call.await,
        }
    };
}

impl Telegram for Client {
    type Download = Download;

    async fn set_keys(&self, id: &str, hash: &str) -> ApiResult<()> {
        either!(self, c => c.set_keys(id, hash))
    }
    async fn account(&self) -> ApiResult<Option<String>> {
        either!(self, c => c.account())
    }
    async fn request_code(&self, phone: &str) -> ApiResult<()> {
        either!(self, c => c.request_code(phone))
    }
    async fn sign_in(&self, code: &str) -> ApiResult<SignIn> {
        either!(self, c => c.sign_in(code))
    }
    async fn check_password(&self, password: &str) -> ApiResult<String> {
        either!(self, c => c.check_password(password))
    }
    async fn sign_out(&self) -> ApiResult<()> {
        either!(self, c => c.sign_out())
    }
    async fn chats(&self) -> ApiResult<Vec<ChatInfo>> {
        either!(self, c => c.chats())
    }
    async fn history(
        &self,
        chat: i64,
        kind: History,
        before: Option<i64>,
        limit: usize,
    ) -> ApiResult<Page> {
        either!(self, c => c.history(chat, kind, before, limit))
    }
    async fn counts(&self, chat: i64) -> ApiResult<Counts> {
        either!(self, c => c.counts(chat))
    }
    async fn find(&self, chat: Option<i64>, words: &str, shelf: Shelf) -> ApiResult<Matches> {
        either!(self, c => c.find(chat, words, shelf))
    }
    async fn messages(&self, chat: i64, ids: &[i64]) -> ApiResult<Vec<Message>> {
        either!(self, c => c.messages(chat, ids))
    }
    async fn pictures(&self, chat: i64, msgs: &[i64]) -> ApiResult<Vec<(i64, Vec<u8>)>> {
        either!(self, c => c.pictures(chat, msgs))
    }
    async fn next_update(&self) -> ApiResult<Update> {
        either!(self, c => c.next_update())
    }
    async fn download(&self, chat: i64, msg: i64, offset: u64) -> ApiResult<Download> {
        Ok(match self {
            Self::Real(c) => Download::Real(c.download(chat, msg, offset).await?),
            Self::Demo(c) => Download::Demo(c.download(chat, msg, offset).await?),
        })
    }
}
