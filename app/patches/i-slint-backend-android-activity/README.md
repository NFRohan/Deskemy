> **Deskemy's patched copy** of `i-slint-backend-android-activity` 1.18.1,
> applied with `[patch.crates-io]` in `app/Cargo.toml`. Android only: no other
> build compiles it. The changes, marked "Deskemy", mostly in
> `androidwindowadapter.rs`:
>
> - a mouse wheel or trackpad scrolls (upstream: `todo!()`, a crash);
> - the renderer lets go of its surface when Android takes the window away
>   (`TerminateWindow`), and draws nothing until there's a new one;
> - the back gesture and button go to a handler of the app's
>   (`set_back_handler`, in `lib.rs` and `javahelper.rs` too);
> - touch moves that waited out a slow frame are dispatched as one, or a
>   swipe's speed comes out far too high and lists fling to their end.
>
> Re-apply when upgrading Slint (it must match the `slint` version exactly).


**NOTE**: This library is an **internal** crate of the [Slint project](https://slint.dev).

**WARNING**: This crate does not follow the semver convention for versioning and can
only be used with `version = "=x.y.z"` in Cargo.toml.

# Slint Android Activity Backend

This crate implements the Android backend/platform for Slint.

It uses the [android-activity](https://github.com/rust-mobile/android-activity) crate
to initialize the app and provide events handling.

It can be used by using functions from the [slint::android](https://slint.dev/docs/rust/slint/android/) module
