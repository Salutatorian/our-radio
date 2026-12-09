//! Drive Spotify or a YouTube tab the user already has open.
//! Windows reports those players to the same media keys the keyboard uses.
//! This does not download audio.

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum App {
    Spotify,
    YouTube,
}

pub enum Order {
    Play,
    Pause,
    Next,
    Previous,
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
    pub fn order(&self, app: App, order: Order) {
        let Some(session) = self.session(app) else {
            return;
        };
        let call = match order {
            Order::Play => session.TryPlayAsync(),
            Order::Pause => session.TryPauseAsync(),
            Order::Next => session.TrySkipNextAsync(),
            Order::Previous => session.TrySkipPreviousAsync(),
        };
        if let Ok(op) = call {
            let _ = op.get();
        }
    }

    pub fn line(&self, app: App) -> String {
        let Some(session) = self.session(app) else {
            return match app {
                App::Spotify => "Open the Spotify app".to_string(),
                App::YouTube => "Start a YouTube video in your browser".to_string(),
            };
        };
        let Ok(props) = session.TryGetMediaPropertiesAsync() else {
            return app_name(app).to_string();
        };
        let Ok(props) = props.get() else {
            return app_name(app).to_string();
        };
        let title = hstring_text(props.Title().ok());
        let artist = hstring_text(props.Artist().ok());
        match (artist.is_empty(), title.is_empty()) {
            (true, true) => app_name(app).to_string(),
            (true, false) => title,
            (false, true) => artist,
            (false, false) => format!("{artist} - {title}"),
        }
    }

    fn session(&self, app: App) -> Option<GlobalSystemMediaTransportControlsSession> {
        if let Ok(current) = self.manager.GetCurrentSession() {
            if matches_app(&current, app) {
                return Some(current);
            }
        }
        let sessions = self.manager.GetSessions().ok()?;
        let count = sessions.Size().ok()?;
        let mut browser = None;
        for index in 0..count {
            let session = sessions.GetAt(index).ok()?;
            let id = app_id(&session);
            if app == App::Spotify && id.contains("spotify") {
                return Some(session);
            }
            if app == App::YouTube && id.contains("youtube") {
                return Some(session);
            }
            if app == App::YouTube && is_browser(&id) {
                browser = Some(session);
            }
        }
        browser
    }
}

fn app_name(app: App) -> &'static str {
    match app {
        App::Spotify => "Spotify",
        App::YouTube => "YouTube",
    }
}

fn app_id(session: &GlobalSystemMediaTransportControlsSession) -> String {
    session.SourceAppUserModelId().map(|id| hstring_text(Some(id)).to_lowercase()).unwrap_or_default()
}

fn matches_app(session: &GlobalSystemMediaTransportControlsSession, app: App) -> bool {
    let id = app_id(session);
    match app {
        App::Spotify => id.contains("spotify"),
        App::YouTube => id.contains("youtube") || is_browser(&id),
    }
}

fn is_browser(id: &str) -> bool {
    id.contains("chrome") || id.contains("msedge") || id.contains("firefox") || id.contains("opera") || id.contains("brave")
}

fn hstring_text(value: Option<windows::core::HSTRING>) -> String {
    value.map(|text| text.to_string()).unwrap_or_default()
}
