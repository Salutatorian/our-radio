//! Control a running Spotify desktop session.
//! Windows reports those players to the same media keys the keyboard uses.
//! This does not download audio.

#[cfg(feature = "desktop-music")]
use std::thread::{self, JoinHandle};
#[cfg(feature = "desktop-music")]
use std::time::{Duration, Instant};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

#[derive(Debug, PartialEq, Eq)]
pub enum Order {
    Play,
    Pause,
    Next,
    Previous,
    #[cfg(feature = "desktop-music")]
    Toggle,
}

#[cfg(feature = "desktop-music")]
pub fn spotify_order(order: Order) -> Option<bool> {
    connect()?.order(order)
}

#[cfg(feature = "desktop-music")]
type Track = (String, String);

#[cfg(feature = "desktop-music")]
fn spotify_track() -> Option<Track> {
    let remote = connect()?;
    let session = remote.session()?;
    let props = session.TryGetMediaPropertiesAsync().ok()?.get().ok()?;
    let title = hstring_text(props.Title().ok());
    let artist = hstring_text(props.Artist().ok());
    (!title.trim().is_empty()).then_some((title, artist))
}

#[cfg(feature = "desktop-music")]
#[derive(Default)]
pub struct DesktopTitles {
    pending: Option<JoinHandle<Option<Track>>>,
    track: Option<Track>,
    next_read: Option<Instant>,
}

#[cfg(feature = "desktop-music")]
impl DesktopTitles {
    pub fn poll(&mut self, visible: bool) -> Option<&Track> {
        if self.pending.as_ref().is_some_and(JoinHandle::is_finished) {
            let result = self.pending.take()?.join().ok().flatten();
            if visible && self.next_read.is_some() {
                self.track = result;
            }
        }
        if !visible {
            self.track = None;
            self.next_read = None;
            return None;
        }
        let now = Instant::now();
        if self.pending.is_none() && self.next_read.is_none_or(|next| now >= next) {
            self.next_read = Some(now + Duration::from_secs(1));
            self.pending = thread::Builder::new().spawn(spotify_track).ok();
        }
        self.track.as_ref()
    }
}

#[cfg(all(test, feature = "desktop-music"))]
#[test]
fn closing_the_wheel_clears_the_title_and_does_not_start_a_read() {
    let mut titles = DesktopTitles {
        track: Some(("Song title".to_owned(), "Artist".to_owned())),
        next_read: Some(Instant::now() + Duration::from_secs(1)),
        ..DesktopTitles::default()
    };
    assert!(titles.poll(true).is_some());
    assert!(titles.poll(false).is_none());
    assert!(titles.track.is_none());
    assert!(titles.pending.is_none());
}

pub struct Remote {
    manager: GlobalSystemMediaTransportControlsSessionManager,
}

pub fn connect() -> Option<Remote> {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync().ok()?.get().ok()?;
    Some(Remote { manager })
}

impl Remote {
    pub fn order(&self, order: Order) -> Option<bool> {
        order_session(self.session(), order)
    }

    fn session(&self) -> Option<GlobalSystemMediaTransportControlsSession> {
        if let Ok(current) = self.manager.GetCurrentSession() {
            if app_id(&current).contains("spotify") {
                return Some(current);
            }
        }
        let sessions = self.manager.GetSessions().ok()?;
        let count = sessions.Size().ok()?;
        for index in 0..count {
            let session = sessions.GetAt(index).ok()?;
            let id = app_id(&session);
            if id.contains("spotify") {
                return Some(session);
            }
        }
        None
    }
}

fn order_session(session: Option<GlobalSystemMediaTransportControlsSession>, order: Order) -> Option<bool> {
    let session = session?;
    let call = match order {
        Order::Play => session.TryPlayAsync(),
        Order::Pause => session.TryPauseAsync(),
        Order::Next => session.TrySkipNextAsync(),
        Order::Previous => session.TrySkipPreviousAsync(),
        #[cfg(feature = "desktop-music")]
        Order::Toggle => session.TryTogglePlayPauseAsync(),
    };
    Some(call.and_then(|op| op.get()).unwrap_or(false))
}

#[cfg(all(test, feature = "desktop-music"))]
#[test]
fn missing_desktop_session_is_a_no_op() {
    assert_eq!(order_session(None, Order::Toggle), None);
    assert_eq!(order_session(None, Order::Next), None);
}

fn app_id(session: &GlobalSystemMediaTransportControlsSession) -> String {
    session.SourceAppUserModelId().map(|id| hstring_text(Some(id)).to_lowercase()).unwrap_or_default()
}

fn hstring_text(value: Option<windows::core::HSTRING>) -> String {
    value.map(|text| text.to_string()).unwrap_or_default()
}
