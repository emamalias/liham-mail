//! The only way a document can ask for anything.

use crate::{Command, Fetch, PageId};
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use std::collections::HashMap;
use std::sync::mpsc::Sender;

/// Larger pictures are refused before they are decoded.
const MAX_PIXELS: u64 = 40_000_000;

pub struct MailNet {
    pub page: PageId,
    pub inline: HashMap<String, Vec<u8>>,
    pub fetch: Option<Fetch>,
    pub wake: Sender<Command>,
}

fn is_reasonable_picture(data: &[u8]) -> bool {
    image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        .is_some_and(|(w, h)| w > 0 && h > 0 && w as u64 * h as u64 <= MAX_PIXELS)
}

impl NetProvider for MailNet {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        let (page, wake) = (self.page, self.wake.clone());
        let done = move |url: String, data: Option<Vec<u8>>| {
            match data.filter(|d| is_reasonable_picture(d)) {
                Some(d) => handler.bytes(url, Bytes::from(d)),
                None => handler.error(url, "blocked".into()),
            }
            let _ = wake.send(Command::PictureReady { page });
        };
        match request.url.scheme() {
            "data" => {
                let data = data_url::DataUrl::process(&url).ok().and_then(|d| d.decode_to_vec().ok()).map(|d| d.0);
                done(url, data);
            }
            "cid" => {
                let id = request.url.path().to_ascii_lowercase();
                done(url, self.inline.get(&id).cloned());
            }
            "http" | "https" => match &self.fetch {
                Some(f) => f(url.clone(), Box::new(move |d| done(url, d))),
                None => done(url, None),
            },
            _ => done(url, None),
        }
    }
}
