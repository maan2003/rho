//! The chime the desk sounds when a card crosses its line: the zed
//! fork's `agent_done.wav`, as rho-gui played it.
//!
//! The output device is opened for each chime and closed after its tail.
//! Keeping an idle CPAL stream alive makes some ALSA devices spin an output
//! thread.

use std::io::Cursor;
use std::time::Duration;

use anyhow::Context as _;
use rodio::{Decoder, DeviceSinkBuilder, Source as _};

const SOUND: &[u8] = include_bytes!("../assets/sounds/agent_done.wav");

/// Plays the chime once, on a thread of its own; a device that cannot
/// play it says why in the log.
pub(crate) fn play() {
    if let Err(error) = std::thread::Builder::new()
        .name("rho-chime".into())
        .spawn(|| {
            if let Err(error) = play_once() {
                tracing::warn!("the chime did not sound: {error:#}");
            }
        })
    {
        tracing::warn!("the chime did not sound: {error:#}");
    }
}

fn play_once() -> anyhow::Result<()> {
    let sound = Decoder::new(Cursor::new(SOUND)).context("decode the chime")?;
    let duration = sound.total_duration().unwrap_or(Duration::from_secs(1));
    let mut sink = DeviceSinkBuilder::open_default_sink().context("open the audio output")?;
    sink.log_on_drop(false);
    sink.mixer().add(sound);
    std::thread::sleep(duration + Duration::from_millis(100));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sound decodes, and lasts: a chime that fails only on the
    /// user's device would say so only in the log.
    #[test]
    fn the_chime_decodes() {
        let sound = Decoder::new(Cursor::new(SOUND)).unwrap();
        let duration = sound.total_duration().unwrap();
        assert!(duration > Duration::from_millis(100), "{duration:?}");
    }
}
