//! Opening a link (`browser.Page.open`): an http or https address opens
//! as a page, through the page system's `open page`; nothing leaves rho
//! for the system's browser or mail client.

use url::Url;

use crate::Frame;

/// The page system's command that opens a web address.
const OPEN_PAGE: &str = "open page";

/// Opens a link, as `enter` or a click on a message's link and `g x` in
/// an editor do: a web address as a page, the echo line saying the
/// whole address it opened, since a link's words may say another;
/// anything else says that nothing opens it.
pub fn open_link(frame: Frame, href: &str) {
    match web_address(href) {
        Ok(url) => {
            frame.echo(format!("opened: {url}"));
            frame.run_named(OPEN_PAGE, Some(url.into()));
        }
        Err(refused) => frame.echo(refused),
    }
}

/// The web address a link's `href` goes to, or what to say instead. An
/// `href` is a whole URL, not words typed at `open page`: `mailto:a@b.c`
/// is no address at `b.c`.
fn web_address(href: &str) -> Result<Url, String> {
    match Url::parse(href) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => Ok(url),
        // The link went somewhere that could run or read, and rendering
        // dropped it.
        _ if href.is_empty() => Err("nothing opens this link".to_owned()),
        _ => Err(format!("nothing opens {href}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_opens_only_a_web_address_and_says_so_otherwise() {
        let opens = |href: &str| web_address(href).map(String::from);
        assert_eq!(
            opens("https://github.com/o/r/pull/1#x"),
            Ok("https://github.com/o/r/pull/1#x".to_owned())
        );
        assert_eq!(
            opens("HTTP://Example.com"),
            Ok("http://example.com/".to_owned())
        );
        // `open page` would read these as typed words: a host `b.c` with a
        // user `mailto`, a host `tel` on port 123, a host `github.com`.
        assert_eq!(
            opens("mailto:a@b.c"),
            Err("nothing opens mailto:a@b.c".to_owned())
        );
        assert_eq!(opens("tel:123"), Err("nothing opens tel:123".to_owned()));
        assert_eq!(
            opens("github.com/o/r"),
            Err("nothing opens github.com/o/r".to_owned())
        );
        assert_eq!(opens("#fn-1"), Err("nothing opens #fn-1".to_owned()));
        assert_eq!(opens(""), Err("nothing opens this link".to_owned()));
    }
}
