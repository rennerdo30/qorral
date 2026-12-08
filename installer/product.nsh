; Qorral product metadata and dark palette for the shared renner.dev NSIS template.
!define APP_ID "Qorral"
!define APP_NAME "Qorral"
!define APP_FOLDER "Qorral"
!define APP_EXE "qorral-gui.exe"
!define APP_TAGLINE "A fast virtual machine manager built on QEMU."
!define APP_URL "https://github.com/rennerdo30/qorral"
!define APP_VERSION "${VERSION}"
!define PE_VERSION "${VI_VERSION}"
!define APP_ARCH "${ARCH}"
!define APP_LAYOUT "qorral-cli-gui-notices-v1"
!if "${ARCH}" == "arm64"
  !define APP_ARCH_LABEL "Windows ARM64"
  !define APP_NATIVE_ARCH 12
!else if "${ARCH}" == "x64"
  !define APP_ARCH_LABEL "Windows x64"
  !define APP_NATIVE_ARCH 9
!else
  !error "Unsupported Qorral architecture"
!endif
!define OUTPUT_FILE "${OUTFILE}"
!define APP_ICON "..\crates\qorral\assets\qorral.ico"
!define APP_SIDEBAR "art\sidebar.bmp"
!define APP_HEADER "art\header.bmp"
; Qorral dark palette (crates/qorral/src/theme.rs).
!define APP_BACKGROUND "0D0F13"
!define APP_FOREGROUND "E9EDF3"
!define APP_SURFACE "161A21"
!define APP_ACCENT "7B93FF"
