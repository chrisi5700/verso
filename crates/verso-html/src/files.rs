//! What a page may load: files on this computer and data within the page.

use crate::fixes;
use blitz_traits::net::{Bytes, DataUriNetProvider, NetHandler, NetProvider, Request};

/// Larger files are left out.
const MAX_BYTES: u64 = 64 << 20;

#[derive(Default)]
pub(crate) struct Files {
    data: DataUriNetProvider,
}

impl NetProvider for Files {
    fn fetch(&self, page: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        match request.url.scheme() {
            "data" => self.data.fetch(page, request, handler),
            // Another computer must not learn that the page was opened.
            "file" if request.url.host().is_none() => match read(&request) {
                Ok(bytes) => handler.bytes(url, bytes),
                Err(error) => handler.error(url, error),
            },
            _ => handler.error(url, "Only files are loaded".into()),
        }
    }
}

fn read(request: &Request) -> Result<Bytes, String> {
    let path = request.url.to_file_path();
    let path = path.map_err(|()| "Not a file".to_owned())?;
    let about = std::fs::metadata(&path).map_err(|error| error.to_string())?;
    // Reading a device might never end.
    if !about.is_file() || about.len() > MAX_BYTES {
        return Err("Not a file of a sensible size".into());
    }
    let bytes = std::fs::read(&path).map_err(|error| error.to_string())?;
    let is_css = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("css"));
    match std::str::from_utf8(&bytes) {
        Ok(css) if is_css => Ok(fixes::keep_unknown(css).into_owned().into()),
        _ => Ok(bytes.into()),
    }
}
