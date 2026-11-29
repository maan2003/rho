//! A click on a link in the window's page. Blitz hands it to the
//! document's navigation provider, whose default opens an http, https or
//! mailto address with the system's browser or mail client. rho-gui's
//! opens it in rho instead, as `enter` on the link does
//! ([`rho_gui_frame::open_link`]): what a message links to leaves rho
//! only through a page the user opened.

use std::sync::Arc;

use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use futures::StreamExt as _;
use futures::channel::mpsc;
use rho_gui_frame::Frame;

/// The links clicked, as Blitz resolved them, for [`open`].
pub struct Clicks(mpsc::UnboundedSender<String>);

impl Clicks {
    pub fn new() -> (Arc<dyn NavigationProvider>, mpsc::UnboundedReceiver<String>) {
        let (clicked, clicks) = mpsc::unbounded();
        (Arc::new(Clicks(clicked)), clicks)
    }
}

impl NavigationProvider for Clicks {
    // Called while the page dispatches the click; the link opens once
    // the window is done with it.
    fn navigate_to(&self, options: NavigationOptions) {
        let _ = self.0.unbounded_send(options.url.into());
    }
}

/// Opens each link clicked in the window.
pub async fn open(frame: Frame, mut clicks: mpsc::UnboundedReceiver<String>) {
    while let Some(link) = clicks.next().await {
        rho_gui_frame::open_link(frame, &link);
    }
}
