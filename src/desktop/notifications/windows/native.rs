//! Native installation preflight and original in-process WinRT objects.
//! Registration is an explicit installer operation; this worker never repairs it.
use super::{
    activation,
    callbacks::{Candidate, Slot},
    setting, wire, Native,
};
use crate::{config::Config, desktop::store::Location, host, platform};
use ::windows::{
    core::{IInspectable, Interface, HSTRING},
    Data::Xml::Dom::XmlDocument,
    Foundation::{DateTime, IReference, PropertyValue, TypedEventHandler},
    Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
    UI::Notifications::{
        NotificationSetting, ToastDismissalReason, ToastDismissedEventArgs, ToastFailedEventArgs,
        ToastNotification, ToastNotificationManager, ToastNotifier,
    },
};
use std::{collections::BTreeMap, mem::size_of, ptr};
use windows_sys::Win32::System::Registry::*;
use wire::{Action, Command, NativeId, Platform, Refusal, Session};

const APPLICATION_KEY: &str = r"Software\Classes\AppUserModelId\com.hgdev.hgs-tray";
const ABI_VALUE: &str = "HGSDesktopNotificationABI";
const CONFIGURATION_VALUE: &str = "HGSDesktopConfiguration";

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}
fn registry_string(key: &str, name: &str) -> Option<String> {
    let mut value = vec![0u16; 32768];
    let mut bytes = (value.len() * size_of::<u16>()) as u32;
    // A fixed local HKCU value, one bounded read, no expansion or fallback view.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ | RRF_NOEXPAND,
            ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if result != 0 || bytes < 2 || bytes as usize > value.len() * 2 || !bytes.is_multiple_of(2) {
        return None;
    }
    value.truncate(bytes as usize / 2);
    if value.pop() != Some(0) || value.contains(&0) {
        return None;
    }
    String::from_utf16(&value).ok()
}

struct Installation {
    configuration: String,
    sid: String,
    session: u32,
    image: String,
    command: String,
}
impl Installation {
    fn select(config: &Config, session: &Session) -> Result<Self, &'static str> {
        let location = Location::new(config).map_err(|_| "configuration_unavailable")?;
        if !session.valid()
            || session.platform != Platform::Windows
            || location.configuration != session.configuration
        {
            return Err("configuration_changed");
        }
        let (image, command) = selected_command(config)?;
        let sid = host::token::user_sid().map_err(|_| "user_unavailable")?;
        if matches!(sid.as_str(), "S-1-5-18" | "S-1-5-19" | "S-1-5-20")
            || sid.starts_with("S-1-5-80-")
        {
            return Err("interactive_user_required");
        }
        Ok(Self {
            configuration: location.configuration,
            sid,
            session: host::token::interactive_desktop_session()
                .ok_or("interactive_session_unavailable")?,
            image,
            command,
        })
    }
    fn check(&self) -> bool {
        host::token::user_sid().ok().as_ref() == Some(&self.sid)
            && host::token::interactive_desktop_session() == Some(self.session)
            && self.registered(registry_string).is_ok()
    }
    /// The explicit registration, exactly, read through `read`. Otherwise the
    /// closed diagnostic: another image under otherwise exact values is
    /// `notification_registration_other_image`; anything else is unavailable.
    /// Neither is a selection, permission or repair.
    fn registered(&self, read: impl Fn(&str, &str) -> Option<String>) -> Result<(), &'static str> {
        let class = format!(r"Software\Classes\CLSID\{}", activation::CLSID_TEXT);
        let fixed = read(APPLICATION_KEY, ABI_VALUE).as_deref() == Some(wire::ABI)
            && read(APPLICATION_KEY, CONFIGURATION_VALUE).as_ref() == Some(&self.configuration)
            && read(APPLICATION_KEY, "CustomActivator").as_deref() == Some(activation::CLSID_TEXT)
            && read(APPLICATION_KEY, "DisplayName").as_deref() == Some("Zerus")
            && read(&class, ABI_VALUE).as_deref() == Some(wire::ABI)
            && read(&class, CONFIGURATION_VALUE).as_ref() == Some(&self.configuration);
        let command = read(&format!(r"{class}\LocalServer32"), "");
        if fixed && command.as_ref() == Some(&self.command) {
            return Ok(());
        }
        if fixed
            && command.is_some_and(|registered| {
                super::registration::names_other_image(&registered, &self.command, &self.image)
            })
        {
            return Err("notification_registration_other_image");
        }
        Err("notification_registration_unavailable")
    }
}

/// The expected Toast command, self-anchored (zerus-mgw2v): this service's own
/// native canonical image and its actual config and state directories,
/// normalised by the registration writers' own definition_directories. No
/// HOME, USERPROFILE, HGS_EXECUTABLE, registry-derived image, sibling search
/// or fallback selector takes part. It matches the registered command path
/// and arguments; it is not a content or Grant proof.
fn selected_command(config: &Config) -> Result<(String, String), &'static str> {
    let image =
        platform::canonical(std::env::current_exe().map_err(|_| "selected_cli_unavailable")?)
            .map_err(|_| "selected_cli_unavailable")?;
    let image = image.to_str().ok_or("selected_cli_unavailable")?.to_owned();
    let (config_dir, state_dir) = crate::desktop::registration::definition_directories(config)
        .map_err(|_| "configuration_unavailable")?;
    let command = super::registration::expected_command(
        &image,
        config_dir.to_str().ok_or("configuration_unavailable")?,
        state_dir.to_str().ok_or("configuration_unavailable")?,
    )?;
    Ok((image, command))
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// The original Toast object for one post: launch correlation, untrusted text
/// as escaped content and the exact tag/group. No posting effect, registry or
/// notifier access happens here; malformed text refuses before any Show.
fn toast(
    request_id: &str,
    title: &str,
    body: &str,
    tag: &str,
    group: &str,
) -> Result<ToastNotification, Refusal> {
    let xml = XmlDocument::new().map_err(|_| Refusal::Unsupported)?;
    let document = format!(
        "<toast launch=\"{}{}\"><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        super::callbacks::PREFIX,
        escape(request_id),
        escape(title),
        escape(body)
    );
    xml.LoadXml(&HSTRING::from(document))
        .map_err(|_| Refusal::InvalidCommand)?;
    let toast =
        ToastNotification::CreateToastNotification(&xml).map_err(|_| Refusal::Unsupported)?;
    toast
        .SetTag(&HSTRING::from(tag))
        .and_then(|()| toast.SetGroup(&HSTRING::from(group)))
        .map_err(|_| Refusal::InvalidCommand)?;
    Ok(toast)
}

// A private identity-less initialization toast, never a user notification.
// SuppressPopup prevents a banner, not an Action Center entry. Immediate exact
// removal is the normal path; if removal fails, only the brand-only entry may
// remain until its 15-second expiry. It has no launch argument or delegates:
// empty activation is rejected by Slot, and the cold COM entry exits 78.
const BOOTSTRAP_GROUP: &str = "hgs-bootstrap";
const BOOTSTRAP_SECONDS: u128 = 15;
fn bootstrap_toast(tag: &str) -> Result<ToastNotification, Refusal> {
    let make = || -> ::windows::core::Result<ToastNotification> {
        let xml = XmlDocument::new()?;
        xml.LoadXml(&HSTRING::from("<toast><visual><binding template=\"ToastGeneric\"><text>Zerus</text></binding></visual></toast>"))?;
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        toast.SetTag(&HSTRING::from(tag))?;
        toast.SetGroup(&HSTRING::from(BOOTSTRAP_GROUP))?;
        toast.SetSuppressPopup(true)?;
        Ok(toast)
    };
    let toast = make().map_err(|_| Refusal::GetterFailed)?;
    let since_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Refusal::GetterFailed)?;
    let ticks = (since_unix.as_nanos() / 100)
        .checked_add(116_444_736_000_000_000 + BOOTSTRAP_SECONDS * 10_000_000)
        .and_then(|value| i64::try_from(value).ok())
        .ok_or(Refusal::GetterFailed)?;
    let boxed = PropertyValue::CreateDateTime(DateTime {
        UniversalTime: ticks,
    })
    .and_then(|value| value.cast::<IReference<DateTime>>())
    .map_err(|_| Refusal::GetterFailed)?;
    toast
        .SetExpirationTime(&boxed)
        .map_err(|_| Refusal::GetterFailed)?;
    Ok(toast)
}

struct Observed {
    toast: ToastNotification,
    activated: Option<i64>,
    dismissed: Option<i64>,
    failed: Option<i64>,
    retired: bool,
}
impl Observed {
    fn detach(&mut self) -> bool {
        if self
            .activated
            .is_some_and(|id| self.toast.RemoveActivated(id).is_ok())
        {
            self.activated = None;
        }
        if self
            .dismissed
            .is_some_and(|id| self.toast.RemoveDismissed(id).is_ok())
        {
            self.dismissed = None;
        }
        if self
            .failed
            .is_some_and(|id| self.toast.RemoveFailed(id).is_ok())
        {
            self.failed = None;
        }
        self.activated.is_none() && self.dismissed.is_none() && self.failed.is_none()
    }
}

/// Release the last native object a backend owns, then leave its apartment.
/// Releasing a WinRT object after RoUninitialize faults the process
/// (0xC0000005), so this order is the contract (zerus-1an7q).
fn release_then_uninitialize<T>(owned: &mut Option<T>, uninitialize: impl FnOnce()) {
    drop(owned.take());
    uninitialize();
}

pub(super) struct Backend {
    installation: Installation,
    /// Released by shutdown() inside the apartment, before RoUninitialize;
    /// absent afterwards, and every use refuses then (zerus-1an7q).
    notifier: Option<ToastNotifier>,
    slot: Slot,
    registration: activation::Registration,
    observed: BTreeMap<String, Observed>,
    apartment: bool,
    unavailable: bool,
}
impl Backend {
    pub fn open(config: &Config, session: &Session, slot: Slot) -> Result<Self, &'static str> {
        let installation = Installation::select(config, session)?;
        if !installation.check() {
            return Err(installation
                .registered(registry_string)
                .err()
                .unwrap_or("notification_registration_unavailable"));
        }
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
            .map_err(|_| "notification_apartment_unavailable")?;
        let initialized = (|| {
            let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
                wire::APPLICATION,
            ))
            .map_err(|_| "notification_notifier_unavailable")?;
            let registration = activation::Registration::register(slot.clone())
                .map_err(|_| "notification_activator_unavailable")?;
            Ok(Self {
                installation,
                notifier: Some(notifier),
                slot,
                registration,
                observed: BTreeMap::new(),
                apartment: true,
                unavailable: false,
            })
        })();
        if initialized.is_err() {
            unsafe { RoUninitialize() };
        }
        initialized
    }
    fn shutdown(&mut self) -> bool {
        self.slot.request_stop();
        if self.registration.revoke().is_err() {
            return false;
        }
        self.observed.retain(|_, value| !value.detach());
        if !self.observed.is_empty() || self.slot.retained() != 0 {
            return false;
        }
        if self.apartment {
            // The activator is revoked, every observed toast is detached and
            // dropped, and no delegate or class object retains the slot. The
            // notifier is the last native object here: release it inside the
            // apartment, then leave it (zerus-1an7q).
            release_then_uninitialize(&mut self.notifier, || unsafe { RoUninitialize() });
            self.apartment = false;
        }
        true
    }
    fn history_collision(&self, id: &NativeId) -> Result<bool, ()> {
        let NativeId::Windows { tag, group } = id else {
            return Err(());
        };
        let values = ToastNotificationManager::History()
            .map_err(|_| ())?
            .GetHistoryWithId(&HSTRING::from(wire::APPLICATION))
            .map_err(|_| ())?;
        let count = values.Size().map_err(|_| ())?;
        if count as usize > wire::MAPPINGS {
            return Err(());
        }
        for i in 0..count {
            let value = values.GetAt(i).map_err(|_| ())?;
            if value.Tag().map_err(|_| ())? == tag.as_str()
                && value.Group().map_err(|_| ())? == group.as_str()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
impl setting::Platform for Backend {
    fn setting(&mut self) -> Result<bool, i32> {
        self.notifier
            .as_ref()
            .ok_or(0x8000_4005_u32 as i32)?
            .Setting()
            .map(|value| value == NotificationSetting::Enabled)
            .map_err(|error| error.code().0)
    }
    fn bootstrap(&mut self, cancelled: &dyn Fn() -> bool) -> Result<(), Refusal> {
        let tag = format!("b{}", &uuid::Uuid::new_v4().simple().to_string()[..15]);
        let toast = bootstrap_toast(&tag)?;
        // Registration and the SAME original dispatch are rechecked after
        // construction, immediately before the sole bootstrap Show.
        if !self.apartment || !self.callbacks_current() {
            return Err(Refusal::NotReady);
        }
        if cancelled() {
            return Err(Refusal::Cancelled);
        }
        let shown = self
            .notifier
            .as_ref()
            .ok_or(Refusal::NotReady)?
            .Show(&toast);
        // Attempt cleanup even when Show failed: never retry an uncertain Show.
        let removed = ToastNotificationManager::History().and_then(|history| {
            history.RemoveGroupedTagWithId(
                &HSTRING::from(&tag),
                &HSTRING::from(BOOTSTRAP_GROUP),
                &HSTRING::from(wire::APPLICATION),
            )
        });
        if shown.is_err() || removed.is_err() {
            return Err(Refusal::GetterFailed);
        }
        Ok(())
    }
}

impl Native for Backend {
    fn ensure_post_ready(&mut self, cancelled: &dyn Fn() -> bool) -> Result<(), Refusal> {
        if !self.apartment || !self.callbacks_current() || self.notifier.is_none() {
            return Err(Refusal::NotReady);
        }
        setting::ensure_enabled(self, &setting::ATTEMPTED, cancelled)
    }
    fn unavailable(&self) -> bool {
        self.unavailable
    }
    fn callbacks_current(&mut self) -> bool {
        if !self.installation.check() {
            self.unavailable = true;
        }
        !self.unavailable
    }
    fn close(&mut self) -> bool {
        self.shutdown()
    }
    fn retire(&mut self, request_id: &str) {
        if let Some(value) = self.observed.get_mut(request_id) {
            value.retired = true;
        }
        self.observed
            .retain(|_, value| !value.retired || !value.detach());
    }
    fn prepare(&mut self, command: &Command, id: &NativeId) -> Result<(), Refusal> {
        if !self.apartment || !self.callbacks_current() {
            return Err(Refusal::NotReady);
        }
        let Action::Post { title, body, .. } = &command.action else {
            // Withdrawing an original shown toast is cleanup, even if posting
            // permission was disabled after its original Show.
            return Ok(());
        };
        if self.notifier.is_none() {
            return Err(Refusal::NotReady);
        }
        self.observed
            .retain(|_, value| !value.retired || !value.detach());
        if self.observed.len() >= wire::MAPPINGS {
            return Err(Refusal::Capacity);
        }
        if self.history_collision(id).map_err(|_| Refusal::NotReady)? {
            return Err(Refusal::NotReady);
        }
        let NativeId::Windows { tag, group } = id else {
            return Err(Refusal::InvalidCommand);
        };
        if self.observed.contains_key(&command.binding.request_id) {
            return Err(Refusal::InvalidCommand);
        }
        let toast = toast(&command.binding.request_id, title, body, tag, group)?;
        let request = command.binding.request_id.clone();
        self.observed.insert(
            request.clone(),
            Observed {
                toast,
                activated: None,
                dismissed: None,
                failed: None,
                retired: false,
            },
        );
        let value = self
            .observed
            .get_mut(&request)
            .expect("original prepared toast");
        let sink = self.slot.clone();
        let id = request.clone();
        let held = self.slot.hold().ok_or(Refusal::Capacity)?;
        value.activated = Some(
            value
                .toast
                .Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
                    move |_, _| {
                        let _held = &held;
                        sink.delegate_click(id.clone());
                        Ok(())
                    },
                ))
                .map_err(|_| Refusal::Unsupported)?,
        );
        let sink = self.slot.clone();
        let id = request.clone();
        let held = self.slot.hold().ok_or(Refusal::Capacity)?;
        value.dismissed = Some(
            value
                .toast
                .Dismissed(&TypedEventHandler::<
                    ToastNotification,
                    ToastDismissedEventArgs,
                >::new(move |_, args| {
                    let _held = &held;
                    // A timed-out banner still lives in Action Center. Never turn its
                    // disappearance into a withdrawal or discard its click mapping.
                    if args.as_ref().and_then(|v| v.Reason().ok())
                        == Some(ToastDismissalReason::UserCanceled)
                    {
                        sink.send(Candidate::Closed(id.clone()));
                    }
                    Ok(())
                }))
                .map_err(|_| Refusal::Unsupported)?,
        );
        let sink = self.slot.clone();
        let held = self.slot.hold().ok_or(Refusal::Capacity)?;
        value.failed = Some(
            value
                .toast
                .Failed(
                    &TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(
                        move |_, _| {
                            let _held = &held;
                            sink.send(Candidate::Closed(request.clone()));
                            Ok(())
                        },
                    ),
                )
                .map_err(|_| Refusal::Unsupported)?,
        );
        Ok(())
    }
    fn post(&mut self, command: &Command, _: &NativeId) -> Result<NativeId, ()> {
        let value = self.observed.get(&command.binding.request_id).ok_or(())?;
        self.notifier
            .as_ref()
            .ok_or(())?
            .Show(&value.toast)
            .map_err(|_| ())?;
        Ok(NativeId::Windows {
            tag: value.toast.Tag().map_err(|_| ())?.to_string(),
            group: value.toast.Group().map_err(|_| ())?.to_string(),
        })
    }
    fn withdraw(&mut self, id: &NativeId) -> Result<(), ()> {
        let NativeId::Windows { tag, group } = id else {
            return Err(());
        };
        ToastNotificationManager::History()
            .map_err(|_| ())?
            .RemoveGroupedTagWithId(
                &HSTRING::from(tag),
                &HSTRING::from(group),
                &HSTRING::from(wire::APPLICATION),
            )
            .map_err(|_| ())
    }
}

#[cfg(test)]
mod tests;
