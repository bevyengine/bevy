//! This module provides panic handlers for [Bevy](https://bevy.org)
//! apps, and automatically configures platform specifics (i.e. Wasm or Android).
//!
//! By default, the [`PanicHandlerPlugin`] from this crate is included in Bevy's `DefaultPlugins`.
//!
//! For more fine-tuned control over panic behavior, disable the [`PanicHandlerPlugin`] or
//! `DefaultPlugins` during app initialization.

use crate::{App, Plugin};

/// Adds sensible panic handlers to Apps. This plugin is part of the `DefaultPlugins`. Adding
/// this plugin will setup a panic hook appropriate to your target platform:
/// * On Wasm, logs panics and their stack to the browser console with `console.error`.
/// * Other platforms are currently not setup.
///
/// ```no_run
/// # use bevy_app::{App, NoopPluginGroup as MinimalPlugins, PluginGroup, PanicHandlerPlugin};
/// fn main() {
///     App::new()
///         .add_plugins(MinimalPlugins)
///         .add_plugins(PanicHandlerPlugin)
///         .run();
/// }
/// ```
///
/// If you want to setup your own panic handler, you should disable this
/// plugin from `DefaultPlugins`:
/// ```no_run
/// # use bevy_app::{App, NoopPluginGroup as DefaultPlugins, PluginGroup, PanicHandlerPlugin};
/// fn main() {
///     App::new()
///         .add_plugins(DefaultPlugins.build().disable::<PanicHandlerPlugin>())
///         .run();
/// }
/// ```
#[derive(Default)]
pub struct PanicHandlerPlugin;

impl Plugin for PanicHandlerPlugin {
    fn build(&self, _app: &mut App) {
        #[cfg(feature = "std")]
        {
            static SET_HOOK: std::sync::Once = std::sync::Once::new();
            SET_HOOK.call_once(|| {
                cfg_select! {
                    all(target_family = "wasm", feature = "web") => {
                        // This provides better panic handling in JS engines (displays the panic message and improves the backtrace).
                        std::panic::set_hook(alloc::boxed::Box::new(console_error_panic_hook));
                    }
                    feature = "error_panic_hook" => {
                        let current_hook = std::panic::take_hook();
                        std::panic::set_hook(alloc::boxed::Box::new(
                            bevy_ecs::error::bevy_error_panic_hook(current_hook),
                        ));
                    }
                    // Otherwise use the default target panic hook - Do nothing.
                    _ => (),
                }
            });
        }
    }
}

/// Reports a panic through `console.error`, so it shows up in the browser's developer tools
/// rather than only as an opaque `RuntimeError: unreachable`.
#[cfg(all(feature = "std", feature = "web", target_family = "wasm"))]
fn console_error_panic_hook(info: &std::panic::PanicHookInfo) {
    use alloc::{
        format,
        string::{String, ToString},
    };
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = console, js_name = error)]
        fn console_error(message: &str);

        type Error;

        #[wasm_bindgen(catch, constructor)]
        fn new() -> Result<Error, JsValue>;

        #[wasm_bindgen(catch, method, structural, getter)]
        fn stack(this: &Error) -> Result<Option<String>, JsValue>;

        #[wasm_bindgen(catch, static_method_of = Error, getter = stackTraceLimit)]
        fn stack_trace_limit() -> Result<JsValue, JsValue>;

        #[wasm_bindgen(catch, static_method_of = Error, setter = stackTraceLimit)]
        fn set_stack_trace_limit(limit: f64) -> Result<(), JsValue>;
    }

    /// The number of frames to capture. Unwinding a panic alone takes about 10 frames, which is
    /// V8's default limit, so without raising it no frames from the panicking code would show up.
    const MIN_STACK_FRAMES: f64 = 100.0;

    let capture_stack = || Error::new().ok()?.stack().ok().flatten();
    let stack = match Error::stack_trace_limit()
        .ok()
        .and_then(|limit| limit.as_f64())
    {
        Some(limit) if limit > 0.0 && limit < MIN_STACK_FRAMES => {
            let raised = Error::set_stack_trace_limit(MIN_STACK_FRAMES).is_ok();
            let stack = capture_stack();
            if raised {
                let _ = Error::set_stack_trace_limit(limit);
            }
            stack
        }
        _ => capture_stack(),
    };

    match stack {
        Some(stack) => console_error(&format!("{info}\n\nStack:\n\n{stack}")),
        None => console_error(&info.to_string()),
    }
}
