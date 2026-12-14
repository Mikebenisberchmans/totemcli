//! App-scoped Accessibility actions. Keep the returned AX objects alive for
//! the lifetime of the snapshot. Never synthesize global input events.
use super::{Action, App, Control, View};
use accessibility_sys::*;
use anyhow::{Context, Result, ensure};
use core_foundation::{
    array::CFArray,
    base::{CFType, TCFType},
    boolean::CFBoolean,
    dictionary::CFDictionary,
    number::CFNumber,
    string::CFString,
};
use core_graphics::{access::ScreenCaptureAccess, window};
use std::{
    ffi::c_void,
    ptr,
    time::{Duration, Instant},
};

pub fn permissions() -> (bool, bool) {
    // SAFETY: Non-prompting process checks take no arguments.
    (
        unsafe { AXIsProcessTrusted() },
        ScreenCaptureAccess.preflight(),
    )
}

fn values(array: &CFArray) -> impl Iterator<Item = CFType> + '_ {
    // SAFETY: Window and AX arrays contain retained CF objects. Take a
    // separate reference to each object before the array is released.
    array
        .iter()
        .map(|item| unsafe { CFType::wrap_under_get_rule(*item) })
}

pub fn apps() -> Result<Vec<App>> {
    let list = window::copy_window_info(
        window::kCGWindowListOptionOnScreenOnly | window::kCGWindowListExcludeDesktopElements,
        0,
    )
    .context("The window server is unavailable.")?;
    let mut apps = Vec::new();
    for value in values(&list) {
        let Some(info) = value.downcast_into::<CFDictionary>() else {
            continue;
        };
        let field = |key: &str| {
            let key = CFString::new(key);
            // SAFETY: The window server supplies CF objects for these keys.
            info.find(key.as_concrete_TypeRef().cast::<c_void>())
                .map(|v| unsafe { CFType::wrap_under_get_rule(*v) })
        };
        let number = |key| field(key)?.downcast_into::<CFNumber>()?.to_i32();
        if number("kCGWindowLayer") != Some(0) {
            continue;
        }
        if let (Some(pid), Some(window), Some(name)) = (
            number("kCGWindowOwnerPID"),
            number("kCGWindowNumber"),
            field("kCGWindowOwnerName").and_then(|v| v.downcast_into::<CFString>()),
        ) && pid > 0
            && window > 0
            && !apps.iter().any(|a: &App| a.pid == pid)
        {
            apps.push(App {
                name: name.to_string(),
                pid,
                window,
            });
        }
    }
    Ok(apps)
}

// Called only with a bundle identifier from the local launcher list.
pub fn launch(bundle: &str) -> Result<()> {
    let status = std::process::Command::new("/usr/bin/open")
        .args(["-g", "-b", bundle])
        .stdin(std::process::Stdio::null())
        .output()?;
    ensure!(
        status.status.success(),
        "Could not open the app. Open its window and try again."
    );
    Ok(())
}

#[derive(PartialEq)]
pub struct Element(CFType);

impl Element {
    fn raw(&self) -> AXUIElementRef {
        self.0.as_CFTypeRef().cast_mut().cast()
    }
    fn from_value(value: CFType, pid: i32) -> Option<Self> {
        let element = Self(value);
        let mut owner = 0;
        // SAFETY: Check the runtime type before the first AX call and
        // restrict all nested content and targets to the bound process.
        unsafe {
            if element.0.type_of() != AXUIElementGetTypeID()
                || AXUIElementGetPid(element.raw(), &mut owner) != 0
                || owner != pid
            {
                return None;
            }
            AXUIElementSetMessagingTimeout(element.raw(), 0.4);
        }
        Some(element)
    }
    fn attr(&self, name: &str) -> Option<CFType> {
        let mut value = ptr::null();
        let key = CFString::new(name);
        // SAFETY: The element and key are live for the call. On success
        // Copy returns a new reference owned by the resulting CFType.
        unsafe {
            if AXUIElementCopyAttributeValue(self.raw(), key.as_concrete_TypeRef(), &mut value) != 0
                || value.is_null()
            {
                return None;
            }
            Some(CFType::wrap_under_create_rule(value))
        }
    }
    fn text(&self, name: &str) -> Option<String> {
        let value = self.attr(name)?.downcast_into::<CFString>()?;
        let text: String = value.to_string().chars().take(160).collect();
        (!text.trim().is_empty()).then_some(text)
    }
    // Compare in place. Never serialize the contents of an editable control.
    pub fn value_is(&self, expected: &str) -> Option<bool> {
        let value = self.attr("AXValue")?.downcast_into::<CFString>()?;
        Some(value == CFString::new(expected))
    }
    fn actions(&self, role: &str) -> Vec<&'static str> {
        if self
            .attr("AXEnabled")
            .and_then(|v| v.downcast_into::<CFBoolean>())
            .is_some_and(|b| !bool::from(b))
        {
            return vec![];
        }
        let mut out = Vec::new();
        let mut actions = ptr::null();
        // SAFETY: On success, the copied array owns its action names.
        unsafe {
            if AXUIElementCopyActionNames(self.raw(), &mut actions) == 0 && !actions.is_null() {
                let names: CFArray = CFArray::wrap_under_create_rule(actions);
                for name in values(&names).filter_map(|v| v.downcast_into::<CFString>()) {
                    let name = name.to_string();
                    if let Some((verb, _)) = ACTIONS.iter().find(|(_, ax)| *ax == name) {
                        out.push(*verb);
                    }
                }
            }
            if matches!(
                role,
                "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSearchField"
            ) {
                for (verb, name) in [("set", "AXValue"), ("type", "AXSelectedText")] {
                    let mut writable = 0;
                    if AXUIElementIsAttributeSettable(
                        self.raw(),
                        CFString::new(name).as_concrete_TypeRef(),
                        &mut writable,
                    ) == 0
                        && writable != 0
                    {
                        out.push(verb);
                    }
                }
            }
        }
        out
    }
}

const ACTIONS: &[(&str, &str)] = &[
    ("click", "AXPress"),
    ("menu", "AXShowMenu"),
    ("confirm", "AXConfirm"),
    ("increment", "AXIncrement"),
    ("decrement", "AXDecrement"),
    ("up", "AXScrollUpByPage"),
    ("down", "AXScrollDownByPage"),
    ("left", "AXScrollLeftByPage"),
    ("right", "AXScrollRightByPage"),
];

pub fn read(app: &App) -> Result<View> {
    ensure!(
        permissions().0,
        "Enable Accessibility for this terminal in System Settings → Privacy & Security, then retry."
    );
    ensure!(
        apps()?.contains(app),
        "App or front window changed. Select it again."
    );
    // SAFETY: AX creates a retained reference for this application PID.
    let value = unsafe {
        let raw = AXUIElementCreateApplication(app.pid);
        ensure!(!raw.is_null(), "Could not open this app.");
        CFType::wrap_under_create_rule(raw.cast())
    };
    let root = Element::from_value(value, app.pid).context("App closed.")?;
    let window = root
        .attr("AXFocusedWindow")
        .or_else(|| root.attr("AXMainWindow"))
        .and_then(|v| Element::from_value(v, app.pid))
        .context("No accessible window. Show the app and try again.")?;
    let mut stack = vec![(window, 0)];
    let mut controls = Vec::new();
    let mut truncated = false;
    let start = Instant::now();
    while let Some((el, depth)) = stack.pop() {
        if controls.len() >= 192 || start.elapsed() > Duration::from_secs(3) {
            truncated = true;
            break;
        }
        let Some(role) = el.text("AXRole") else {
            continue;
        };
        let subrole = el.text("AXSubrole");
        if role.contains("Secure")
            || subrole
                .as_ref()
                .is_some_and(|s| s.contains("Secure") || s.contains("Password"))
            || el
                .attr("AXProtectedContent")
                .and_then(|v| v.downcast_into::<CFBoolean>())
                .is_some_and(bool::from)
        {
            continue;
        }
        if depth < 18
            && let Some(children) = el
                .attr("AXChildren")
                .and_then(|v| v.downcast_into::<CFArray>())
        {
            let room = 192usize.saturating_sub(controls.len() + stack.len());
            truncated |= children.len() as usize > room;
            let children = values(&children)
                .take(room)
                .filter_map(|v| Element::from_value(v, app.pid))
                .collect::<Vec<_>>();
            stack.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
        }
        let label = el
            .text("AXTitle")
            .or_else(|| el.text("AXDescription"))
            .or_else(|| {
                (role == "AXStaticText")
                    .then(|| el.text("AXValue"))
                    .flatten()
            })
            .unwrap_or_default();
        let role = match subrole.as_deref() {
            Some("AXSearchField") if role == "AXTextField" => "AXSearchField".to_owned(),
            Some("AXTabButton") if role == "AXRadioButton" => "AXTabButton".to_owned(),
            _ => role,
        };
        let actions = el.actions(&role);
        let empty = if actions.contains(&"set") || actions.contains(&"type") {
            el.value_is("")
        } else {
            None
        };
        controls.push(Control {
            element_index: controls.len() + 1,
            role,
            label,
            actions,
            empty,
            element: el,
            depth,
        });
    }
    ensure!(
        !controls.is_empty(),
        "No accessible controls in this window."
    );
    Ok(View {
        app: app.clone(),
        controls,
        truncated,
    })
}

pub fn apply(view: &View, action: &Action) -> Result<()> {
    let old = view.control(action)?;
    let fresh = read(&view.app)?;
    let target = fresh.control(action)?;
    ensure!(
        old == target && view.controls.first() == fresh.controls.first(),
        "The control or window changed. Inspect again before acting."
    );
    // SAFETY: This is the original retained, typed AX object. The same
    // identity, label, role, PID and supported operation were just rechecked.
    let code = unsafe {
        match action.action.as_str() {
            "set" | "type" => {
                let attr = CFString::new(if action.action == "set" {
                    "AXValue"
                } else {
                    "AXSelectedText"
                });
                let text = CFString::new(&action.text);
                AXUIElementSetAttributeValue(
                    old.element.raw(),
                    attr.as_concrete_TypeRef(),
                    text.as_CFTypeRef(),
                )
            }
            verb => {
                let (_, name) = ACTIONS
                    .iter()
                    .find(|(v, _)| *v == verb)
                    .context("Unknown action.")?;
                AXUIElementPerformAction(
                    old.element.raw(),
                    CFString::new(name).as_concrete_TypeRef(),
                )
            }
        }
    };
    ensure!(
        code == 0,
        "App returned Accessibility error {code}. Inspect the window before retrying."
    );
    Ok(())
}

pub fn shot(app: &App) -> Result<Vec<u8>> {
    ensure!(
        permissions().1,
        "Enable Screen Recording for this terminal before capturing a window."
    );
    ensure!(
        apps()?.contains(app),
        "Window changed. Select the app again."
    );
    let mut directory = tempfile::Builder::new();
    directory.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let dir = directory.tempdir()?;
    let path = dir.path().join("window.png");
    let result = std::process::Command::new("/usr/sbin/screencapture")
        .args(["-x", "-o", "-t", "png", "-l", &app.window.to_string()])
        .arg(&path)
        .stdin(std::process::Stdio::null())
        .output()?;
    ensure!(
        result.status.success() && apps()?.contains(app),
        "Could not capture this window."
    );
    crate::journal::read_bounded(&path, 8 * 1024 * 1024).context("Window capture exceeded 8 MiB.")
}
