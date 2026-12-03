; Installer for Anything (NSIS 3).
;
;   makensis -DVERSION=0.1.0 -DBIN_DIR=..\..\target\release packaging\windows\installer.nsi
;
; Installs for the current user only, so no administrator rights are needed.

Unicode true
!include "MUI2.nsh"
!include "FileFunc.nsh"

!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef BIN_DIR
  !define BIN_DIR "..\..\target\release"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "anything-${VERSION}-windows-x64-setup.exe"
!endif

!define APP "Anything"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Anything"
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define APPROVED_KEY "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"

Name "${APP}"
OutFile "${OUT_FILE}"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\Anything"
InstallDirRegKey HKCU "Software\Anything" "InstallDir"
SetCompressor /SOLID lzma
ManifestDPIAware true
ShowInstDetails nevershow
ShowUninstDetails nevershow

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "FileDescription" "${APP} setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "MIT licence"

!define MUI_ICON "..\..\assets\anything.ico"
!define MUI_UNICON "..\..\assets\anything.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\anything.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Start ${APP}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "..\..\LICENSE"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

; A running program cannot be replaced. Anything keeps running in the
; background, so ask it to stop, then wait until its file can be written.
!macro WaitUntilClosed
  IfFileExists "$INSTDIR\anything.exe" 0 closed
  ExecWait '"$INSTDIR\anything.exe" --quit'
  StrCpy $1 0
  wait_closed:
    ClearErrors
    FileOpen $0 "$INSTDIR\anything.exe" a
    IfErrors 0 close_handle
    IntOp $1 $1 + 1
    Sleep 200
    IntCmp $1 25 retry_closed wait_closed retry_closed
  retry_closed:
    IfFileExists "$INSTDIR\anything.exe" 0 closed
    ClearErrors
    FileOpen $0 "$INSTDIR\anything.exe" a
    IfErrors 0 close_handle
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION \
      "${APP} is running. Close it, then choose Retry." /SD IDCANCEL IDRETRY retry_closed
    Abort
  close_handle:
    FileClose $0
  closed:
!macroend

Section "${APP}" SecProgram
  SectionIn RO
  !insertmacro WaitUntilClosed
  SetOutPath "$INSTDIR"
  File "${BIN_DIR}\anything.exe"
  File "${BIN_DIR}\anything-cli.exe"
  File "..\..\LICENSE"
  File "..\..\README.md"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\anything.exe"

  WriteRegStr HKCU "Software\Anything" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Anything contributors"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\anything.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "Desktop shortcut" SecDesktop
  CreateShortcut "$DESKTOP\${APP}.lnk" "$INSTDIR\anything.exe"
SectionEnd

; The same entry that the program's own settings switch on and off.
Section /o "Start when I sign in" SecAutostart
  WriteRegStr HKCU "${RUN_KEY}" "${APP}" '"$INSTDIR\anything.exe" --background'
  DeleteRegValue HKCU "${APPROVED_KEY}" "${APP}"
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecProgram} \
    "The ${APP} window and the anything-cli command line tool."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} \
    "Put a shortcut to ${APP} on the desktop."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecAutostart} \
    "Start ${APP} in the background when you sign in, so that the index is always up to date and the search window is one shortcut away."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  !insertmacro WaitUntilClosed
  Delete "$INSTDIR\anything.exe"
  Delete "$INSTDIR\anything-cli.exe"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${APP}.lnk"
  Delete "$DESKTOP\${APP}.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "Software\Anything"
  DeleteRegValue HKCU "${RUN_KEY}" "${APP}"
  DeleteRegValue HKCU "${APPROVED_KEY}" "${APP}"

  ; Settings and the search index are only removed on request.
  MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 \
    "Also delete the search index and your ${APP} settings?" /SD IDNO IDNO keep_data
  RMDir /r "$LOCALAPPDATA\Anything"
  RMDir /r "$APPDATA\Anything"
  keep_data:
SectionEnd
