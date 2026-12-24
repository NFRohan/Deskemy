The Android app includes, as shared libraries:

  libmpv.so and libav*.so, libsw*.so (FFmpeg), with libass, dav1d, mbedTLS,
  FreeType, FriBidi, HarfBuzz and Lua inside: from mpv-android's release
  2026-09-17, unmodified. FFmpeg there is built with --enable-gpl and
  --enable-version3, so these libraries, and an app that includes them, are
  under the GNU General Public License version 3 or later.
  Source: https://github.com/mpv-android/mpv-android (buildscripts/)

  libpdfium.so: PDFium, chromium/7881, from pdfium-binaries, unmodified.
  Source: https://github.com/bblanchon/pdfium-binaries

  libc++_shared.so: LLVM's C++ library, from the Android NDK (Apache-2.0
  with LLVM exceptions).

  Slint, under its GPL-3.0 option.
