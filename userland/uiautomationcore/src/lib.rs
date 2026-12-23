//! `UIAutomationCore.dll`: UI Automation, the interface screen readers
//! and accessibility tools read a program's controls through.
//!
//! Unity imports eight functions from here (read off UnityPlayer.dll's
//! import table) to expose its UI to such tools. Muninn has no UI
//! Automation clients - no screen reader, no inspector, nothing that
//! would ever ask - so the true state is "nobody is listening", and each
//! call answers from that:
//!
//! - `UiaClientsAreListening` returns FALSE. A provider is meant to ask
//!   this before doing the work of raising events, and Unity does.
//! - The four `UiaRaise*Event` calls return S_OK for a non-NULL provider:
//!   the event is delivered to every listener, of which there are none.
//!   That is what Windows returns in the same state, and it is not a
//!   claim that anything was shown to anybody. A NULL provider is
//!   E_INVALIDARG.
//! - `UiaDisconnectAllProviders` returns S_OK: no provider was ever
//!   connected, so all of them are disconnected.
//! - `UiaHostProviderFromHwnd` would build the provider Windows itself
//!   supplies for a window's frame. Nothing here can build one, so it
//!   clears the out-pointer and returns E_NOTIMPL - a clean refusal.
//! - `UiaReturnRawElementProvider` is how a window answers the
//!   WM_GETOBJECT message a client sends. No client sends it here; when
//!   it is called anyway it returns 0, the "not handled" answer a window
//!   procedure gives for a message it does not answer.

#![no_std]
#![allow(non_snake_case)]

use core::ffi::c_void;

const S_OK: i32 = 0;
const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaClientsAreListening() -> i32 {
    0
}

fn raised(provider: *mut c_void) -> i32 {
    if provider.is_null() { E_INVALIDARG } else { S_OK }
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaRaiseAutomationEvent(provider: *mut c_void, _event: i32) -> i32 {
    raised(provider)
}

/// The two VARIANTs are passed by value, which on x64 means by pointer
/// to a caller's copy; they are not read.
#[unsafe(no_mangle)]
pub extern "system" fn UiaRaiseAutomationPropertyChangedEvent(
    provider: *mut c_void, _property: i32, _old: *const c_void, _new: *const c_void,
) -> i32 {
    raised(provider)
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaRaiseStructureChangedEvent(
    provider: *mut c_void, _kind: i32, _runtime_id: *mut i32, _length: i32,
) -> i32 {
    raised(provider)
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaRaiseNotificationEvent(
    provider: *mut c_void, _kind: i32, _processing: i32, _display: *const u16, _activity: *const u16,
) -> i32 {
    raised(provider)
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaDisconnectAllProviders() -> i32 {
    S_OK
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaHostProviderFromHwnd(_window: *mut c_void, provider: *mut *mut c_void) -> i32 {
    if provider.is_null() {
        return E_INVALIDARG;
    }
    unsafe { provider.write_unaligned(core::ptr::null_mut()) };
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "system" fn UiaReturnRawElementProvider(
    _window: *mut c_void, _wparam: usize, _lparam: isize, _provider: *mut c_void,
) -> isize {
    0
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
