//! Windows system media transport controls. They route the hardware media
//! keys, headset buttons and the Windows media flyout to this player and show
//! the current track there. Everything runs on the GPUI thread except the
//! button callback, which only forwards a DesktopEvent through the channel.
use crate::desktop::DesktopEvent;
use crate::player::PlaybackRequest;
use std::sync::mpsc::Sender;
use windows::{
    Foundation::TypedEventHandler,
    Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
        SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    },
    Win32::{Foundation::HWND, System::WinRT::ISystemMediaTransportControlsInterop},
    core::{HSTRING, Result, factory},
};

/// Playback state as Windows shows it next to the track.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Playback {
    Stopped,
    Paused,
    Playing,
    Loading,
}

fn transport_event(button: SystemMediaTransportControlsButton) -> Option<DesktopEvent> {
    match button {
        SystemMediaTransportControlsButton::Play => {
            Some(DesktopEvent::Playback(PlaybackRequest::Play))
        }
        SystemMediaTransportControlsButton::Pause => {
            Some(DesktopEvent::Playback(PlaybackRequest::Pause))
        }
        SystemMediaTransportControlsButton::Next => Some(DesktopEvent::Next),
        SystemMediaTransportControlsButton::Previous => Some(DesktopEvent::Previous),
        _ => None,
    }
}

pub struct MediaKeys {
    controls: SystemMediaTransportControls,
    token: i64,
    // Last values sent to Windows; set() is called on every UI tick.
    shown: Option<(String, String, Playback)>,
}

impl MediaKeys {
    /// Classic desktop windows get their controls through the interop factory;
    /// SystemMediaTransportControls::GetForCurrentView only works in UWP views.
    pub fn attach(window: HWND, events: Sender<DesktopEvent>) -> Result<Self> {
        let interop =
            factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
        let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(window) }?;
        controls.SetIsEnabled(true)?;
        controls.SetIsPlayEnabled(true)?;
        controls.SetIsPauseEnabled(true)?;
        controls.SetIsNextEnabled(true)?;
        controls.SetIsPreviousEnabled(true)?;
        let handler = TypedEventHandler::<
            SystemMediaTransportControls,
            SystemMediaTransportControlsButtonPressedEventArgs,
        >::new(move |_, arguments| {
            // Windows calls this on its own thread. The UI drains the channel
            // on its next tick, exactly like tray menu commands.
            if let Some(event) = transport_event(arguments.ok()?.Button()?) {
                let _ = events.send(event);
            }
            Ok(())
        });
        let token = controls.ButtonPressed(&handler)?;
        let mut keys = Self {
            controls,
            token,
            shown: None,
        };
        keys.set("", "", Playback::Stopped)?;
        Ok(keys)
    }

    /// Publish the track and state. Unchanged values return without a call.
    pub fn set(&mut self, title: &str, artist: &str, playback: Playback) -> Result<()> {
        let unchanged_track = self
            .shown
            .as_ref()
            .is_some_and(|(shown_title, shown_artist, _)| {
                shown_title == title && shown_artist == artist
            });
        if unchanged_track
            && self
                .shown
                .as_ref()
                .is_some_and(|(_, _, shown)| *shown == playback)
        {
            return Ok(());
        }
        if !unchanged_track {
            let updater = self.controls.DisplayUpdater()?;
            updater.SetType(MediaPlaybackType::Music)?;
            let music = updater.MusicProperties()?;
            // The flyout needs a title; the application name stands in while
            // no track is loaded.
            music.SetTitle(&HSTRING::from(if title.is_empty() {
                "still."
            } else {
                title
            }))?;
            music.SetArtist(&HSTRING::from(artist))?;
            updater.Update()?;
        }
        self.controls.SetPlaybackStatus(match playback {
            Playback::Stopped => MediaPlaybackStatus::Stopped,
            Playback::Paused => MediaPlaybackStatus::Paused,
            Playback::Playing => MediaPlaybackStatus::Playing,
            Playback::Loading => MediaPlaybackStatus::Changing,
        })?;
        self.shown = Some((title.to_owned(), artist.to_owned(), playback));
        Ok(())
    }
}

impl Drop for MediaKeys {
    fn drop(&mut self) {
        // The handler owns a channel sender; release it with the controls.
        let _ = self.controls.RemoveButtonPressed(self.token);
        let _ = self.controls.SetIsEnabled(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_play_and_pause_request_distinct_states() {
        assert!(matches!(
            transport_event(SystemMediaTransportControlsButton::Play),
            Some(DesktopEvent::Playback(PlaybackRequest::Play))
        ));
        assert!(matches!(
            transport_event(SystemMediaTransportControlsButton::Pause),
            Some(DesktopEvent::Playback(PlaybackRequest::Pause))
        ));
    }
}
