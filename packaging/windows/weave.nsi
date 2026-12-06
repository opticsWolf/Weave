; Weave's NSIS installer (Modern UI 2).
;
; Wraps the single-folder bundle packaging/stage.ps1 produced, so the two can
; never disagree about what ships. Build it from the repo root:
;
;   makensis /DVERSION=1.0.0 ^
;            /DSRCDIR=%CD%\dist\weave-windows-x86_64 ^
;            /DOUTFILE=%CD%\dist\weave-1.0.0-windows-x86_64-setup.exe ^
;            packaging\windows\weave.nsi
;
; The installer never bundles Python: `weave.exe` and `weave-dev.exe` are as
; staged, and the only code that would ever fetch an interpreter is a legacy
; `.py` plugin's own `uv` run.

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "WinMessages.nsh"
!include "StrFunc.nsh"

!define APPNAME "Weave"
!define COMPANY "opticsWolf"
!define APPEXE "weave.exe"
!define DEVTEXE "weave-dev.exe"
!define PROGID "Weave.Graph"
!define GRAPHEXT ".weave"

; --------------------------------------------------------------- build inputs --
; VERSION stamps the Add/Remove Programs entry and the file's version block.
; SRCDIR is the staged bundle; OUTFILE is the installer to write.
!ifndef VERSION
  !define VERSION "0.0.0-dev"
!endif
!ifndef SRCDIR
  !define SRCDIR "..\..\dist\weave-windows-x86_64"
!endif
!ifndef OUTFILE
  !define OUTFILE "..\..\dist\weave-windows-x86_64-setup.exe"
!endif

; MultiUser: one installer, two modes. /currentuser (the default, no admin
; prompt) installs into $LOCALAPPDATA\Programs\Weave; "all users" installs into
; $PROGRAMFILES64\Weave. SHCTX then points at HKCU or HKLM for us.
!define MULTIUSER_EXECUTIONLEVEL Highest
!define MULTIUSER_MUI
!define MULTIUSER_INSTALLMODE_COMMANDLINE
!define MULTIUSER_INSTALLMODE_DEFAULT_CURRENTUSER
!define MULTIUSER_USE_PROGRAMFILES64
!define MULTIUSER_INSTALLMODE_INSTDIR "${APPNAME}"
!include "MultiUser.nsh"

Name "${APPNAME} ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$PROGRAMFILES64\${APPNAME}"
InstallDirRegKey SHCTX "Software\${APPNAME}" "InstallDir"
BrandingText "${APPNAME} ${VERSION}"

SetCompressor /SOLID lzma
Unicode true

!ifdef VERSIONQUAD
  VIProductVersion "${VERSIONQUAD}"
  VIAddVersionKey "ProductName" "${APPNAME}"
  VIAddVersionKey "CompanyName" "${COMPANY}"
  VIAddVersionKey "FileDescription" "${APPNAME} installer"
  VIAddVersionKey "FileVersion" "${VERSION}"
  VIAddVersionKey "ProductVersion" "${VERSION}"
  VIAddVersionKey "LegalCopyright" "${COMPANY}"
!endif

; ------------------------------------------------------------------ UI pages --
!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
; Before the directory page: switching mode changes $INSTDIR's default.
!insertmacro MULTIUSER_PAGE_INSTALLMODE
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

; --------------------------------------------------------------- callbacks ----
Function .onInit
  !insertmacro MULTIUSER_INIT
FunctionEnd

Function un.onInit
  !insertmacro MULTIUSER_UNINIT
FunctionEnd

; ------------------------------------------------------------------ sections --
; The required files. `weave.exe` is `weave-gpui` renamed: the window is the
; product, and `weave-dev` is the CLI beside it.
Section "!${APPNAME} (required)" SEC_CORE
  SectionIn RO
  SetOutPath "$INSTDIR"
  SetOverwrite on

  File "${SRCDIR}\${APPEXE}"
  File "${SRCDIR}\${DEVTEXE}"
  File "${SRCDIR}\LICENSE"
  File "${SRCDIR}\README.txt"
  File /r "${SRCDIR}\LICENSES"

  ; Sidecars are separate native binaries discovered at runtime (Standing Rule
  ; 3); the folder is always created so the opt-in download can land in it.
  CreateDirectory "$INSTDIR\sidecars"
  SetOutPath "$INSTDIR\sidecars"
  File /nonfatal /r "${SRCDIR}\sidecars\*.*"

  ; Shortcuts: the context is the install mode MultiUser chose (all users or
  ; the current user), so $SMPROGRAMS already points at the right Start Menu.
  CreateDirectory "$SMPROGRAMS\${APPNAME}"
  CreateShortCut "$SMPROGRAMS\${APPNAME}\${APPNAME}.lnk" "$INSTDIR\${APPEXE}" "" "$INSTDIR\${APPEXE}" 0
  CreateShortCut "$SMPROGRAMS\${APPNAME}\${APPNAME} developer CLI.lnk" "$INSTDIR\${DEVTEXE}" "" "$INSTDIR\${DEVTEXE}" 0

  ; Uninstaller + Add/Remove Programs.
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr SHCTX "Software\${APPNAME}" "InstallDir" "$INSTDIR"
  WriteRegStr SHCTX "Software\${APPNAME}" "Version" "${VERSION}"

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "DisplayName" "${APPNAME} ${VERSION}"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "DisplayVersion" "${VERSION}"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "Publisher" "${COMPANY}"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "DisplayIcon" "$INSTDIR\${APPEXE}"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "InstallLocation" "$INSTDIR"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "EstimatedSize" "$0"
  WriteRegDWORD SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "NoModify" 1
  WriteRegDWORD SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "NoRepair" 1

  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\App Paths\${APPEXE}" "" "$INSTDIR\${APPEXE}"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\App Paths\${DEVTEXE}" "" "$INSTDIR\${DEVTEXE}"

  ; `.weave` documents open in the window.
  WriteRegStr SHCTX "Software\Classes\${GRAPHEXT}" "" "${PROGID}"
  WriteRegStr SHCTX "Software\Classes\${GRAPHEXT}" "Content Type" "application/x-weave-graph"
  WriteRegStr SHCTX "Software\Classes\${PROGID}" "" "Weave graph"
  WriteRegStr SHCTX "Software\Classes\${PROGID}\DefaultIcon" "" "$INSTDIR\${APPEXE},0"
  WriteRegStr SHCTX "Software\Classes\${PROGID}\shell\open\command" "" '"$INSTDIR\${APPEXE}" "%1"'
  WriteRegStr SHCTX "Software\Classes\Applications\${APPEXE}\shell\open\command" "" '"$INSTDIR\${APPEXE}" "%1"'
SectionEnd

; Optional: the install folder on the *user* PATH, so `weave-dev` works from any
; terminal. HKCU\Environment whatever the install mode: a per-machine install
; should not rewrite a machine-wide PATH to add a CLI.
Section "Add the install folder to the user PATH" SEC_PATH
  ReadRegStr $R9 HKCU "Environment" "Path"
  ${StrStr} $R8 "$R9;" "$INSTDIR;"
  ${If} $R8 != ""
    DetailPrint "$INSTDIR is already on the user PATH"
  ${Else}
    ${If} $R9 == ""
      StrCpy $R9 "$INSTDIR"
    ${Else}
      StrCpy $R9 "$R9;$INSTDIR"
    ${EndIf}
    WriteRegExpandStr HKCU "Environment" "Path" "$R9"
    SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
    DetailPrint "Added $INSTDIR to the user PATH"
  ${EndIf}
SectionEnd

; Optional and unchecked by default: a standard install runs no network code.
; The pinned manifest (sidecars/sidecars.json) is what makes this a download of
; known-good release tags with SHA-256 checksums rather than a hunt for builds.
Section /o "Download local AI sidecars (llama-server & okf)" SEC_SIDECARS
  DetailPrint "Installing the pinned sidecars into $INSTDIR\sidecars"
  ExecWait '"$INSTDIR\${DEVTEXE}" sidecar install all --dir "$INSTDIR\sidecars"' $0
  ${If} $0 != 0
    MessageBox MB_ICONEXCLAMATION|MB_OK "${APPNAME} installed, but the sidecar download failed (exit $0).$\r$\nRun it again later with:$\r$\n    weave-dev sidecar install all --dir $\"$INSTDIR\sidecars$\""
  ${EndIf}
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_CORE} "${APPNAME}: the native window (weave.exe) and the node developer CLI (weave-dev.exe). No Python is bundled or needed."
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_PATH} "Put ${INSTDIR} on the user PATH so weave-dev works from any terminal."
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_SIDECARS} "Download the pinned llama-server, silk-onnx-serve and okf sidecar builds and verify their SHA-256 checksums."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; ---------------------------------------------------------------- uninstall ---
Section "Uninstall"
  ; un.onInit already ran MULTIUSER_UNINIT, so SHCTX ($SMPROGRAMS too) points at
  ; the mode this copy was installed in: all users, or the current user.
  Delete "$SMPROGRAMS\${APPNAME}\${APPNAME}.lnk"
  Delete "$SMPROGRAMS\${APPNAME}\${APPNAME} developer CLI.lnk"
  RMDir "$SMPROGRAMS\${APPNAME}"

  DeleteRegKey SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}"
  DeleteRegKey SHCTX "Software\Microsoft\Windows\CurrentVersion\App Paths\${APPEXE}"
  DeleteRegKey SHCTX "Software\Microsoft\Windows\CurrentVersion\App Paths\${DEVTEXE}"
  DeleteRegKey SHCTX "Software\Classes\Applications\${APPEXE}"
  DeleteRegKey SHCTX "Software\Classes\${PROGID}"
  DeleteRegValue SHCTX "Software\Classes\${GRAPHEXT}" "Content Type"
  DeleteRegKey /ifempty SHCTX "Software\Classes\${GRAPHEXT}"
  DeleteRegKey SHCTX "Software\${APPNAME}"

  ; Drop our entry from the user PATH, wherever the installer left it.
  ReadRegStr $R9 HKCU "Environment" "Path"
  ${UnStrStr} $R8 "$R9;" "$INSTDIR;"
  ${If} $R9 != ""
  ${AndIf} $R8 != ""
    ; Four exact-entry shapes, never a bare substring: `Weave` must not eat
    ; `Weave-extra` or the `bin` inside `Weavein`.
    ${UnStrRep} $R9 "$R9" ";$INSTDIR;" ";"
    ${UnStrRep} $R9 "$R9" "$INSTDIR;" ""
    ${UnStrRep} $R9 "$R9" ";$INSTDIR" ""
    StrCmp $R9 "$INSTDIR" 0 +2
      StrCpy $R9 ""
    WriteRegExpandStr HKCU "Environment" "Path" "$R9"
    SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
  ${EndIf}

  Delete "$INSTDIR\${APPEXE}"
  Delete "$INSTDIR\${DEVTEXE}"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\README.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir /r "$INSTDIR\LICENSES"
  RMDir /r "$INSTDIR\sidecars"
  RMDir "$INSTDIR"
SectionEnd
