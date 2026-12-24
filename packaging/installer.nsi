; PrismDesk installer (NSIS + Modern UI 2).
; Per-user install (no admin / no UAC) into %LOCALAPPDATA%\Programs\PrismDesk.
; Packages the assembled portable folder from ..\target\package\PrismDesk\.
; Build:  powershell -File packaging\make-installer.ps1   (passes /DAPPVER)

Unicode true
!include "MUI2.nsh"

!define APPNAME    "PrismDesk"
!ifndef APPVER
  !error "Pass /DAPPVER=x.y.z (make-installer.ps1 does)"
!endif
!define PUBLISHER  "Amrut Gawade"
!define SRC        "..\target\package\PrismDesk"
!define ICON       "..\crates\pd-engine\assets\icon\prismdesk.ico"
!define UNINSTKEY  "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}"

Name "${APPNAME}"
OutFile "..\dist\${APPNAME}-${APPVER}-setup.exe"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\${APPNAME}"
InstallDirRegKey HKCU "Software\${APPNAME}" "InstallDir"
ShowInstDetails show
ShowUnInstDetails show

VIProductVersion "${APPVER}.0"
VIAddVersionKey "ProductName" "${APPNAME}"
VIAddVersionKey "FileDescription" "${APPNAME} setup"
VIAddVersionKey "CompanyName" "${PUBLISHER}"
VIAddVersionKey "LegalCopyright" "(c) 2026 ${PUBLISHER}"
VIAddVersionKey "FileVersion" "${APPVER}.0"
VIAddVersionKey "ProductVersion" "${APPVER}.0"

!define MUI_ICON   "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APPNAME}.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ${APPNAME}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; Files in use can't be replaced. adb keeps a server running from our folder;
; stop it. If PrismDesk itself is open, ask rather than killing a recording.
!macro StopRunning un
Function ${un}StopRunning
  IfFileExists "$INSTDIR\platform-tools\adb.exe" 0 +2
    nsExec::Exec '"$INSTDIR\platform-tools\adb.exe" kill-server'
  Pop $0
  IfFileExists "$INSTDIR\${APPNAME}.exe" 0 done
  again:
    ClearErrors
    FileOpen $0 "$INSTDIR\${APPNAME}.exe" a
    IfErrors 0 free
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "${APPNAME} is open. Close it and its mirror windows, then choose Retry." /SD IDCANCEL IDRETRY again
      Abort
  free:
    FileClose $0
  done:
FunctionEnd
!macroend
!insertmacro StopRunning ""
!insertmacro StopRunning "un."

Section "Install"
  SetOutPath "$INSTDIR"
  Call StopRunning
  File "${SRC}\PrismDesk.exe"
  File "${SRC}\scrcpy-server-v3.3.1.jar"
  File "${SRC}\prismdesk.ico"
  File "${SRC}\README.txt"
  File "${SRC}\LICENSE.txt"
  File "${SRC}\THIRD-PARTY.txt"

  SetOutPath "$INSTDIR\platform-tools"
  File "${SRC}\platform-tools\adb.exe"
  File "${SRC}\platform-tools\AdbWinApi.dll"
  File "${SRC}\platform-tools\AdbWinUsbApi.dll"
  File "${SRC}\platform-tools\NOTICE.txt"

  SetOutPath "$INSTDIR" ; the shortcuts' working folder
  ; Shortcuts (Start Menu + Desktop).
  CreateDirectory "$SMPROGRAMS\${APPNAME}"
  CreateShortcut "$SMPROGRAMS\${APPNAME}\${APPNAME}.lnk" "$INSTDIR\${APPNAME}.exe" "" "$INSTDIR\prismdesk.ico"
  CreateShortcut "$SMPROGRAMS\${APPNAME}\Uninstall ${APPNAME}.lnk" "$INSTDIR\Uninstall.exe"
  CreateShortcut "$DESKTOP\${APPNAME}.lnk" "$INSTDIR\${APPNAME}.exe" "" "$INSTDIR\prismdesk.ico"

  ; Uninstaller + registry.
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "Software\${APPNAME}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayName" "${APPNAME}"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayVersion" "${APPVER}"
  WriteRegStr HKCU "${UNINSTKEY}" "Publisher" "${PUBLISHER}"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayIcon" "$INSTDIR\prismdesk.ico"
  WriteRegStr HKCU "${UNINSTKEY}" "URLInfoAbout" "https://amrut.is-a.dev"
  WriteRegStr HKCU "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\Uninstall.exe$\""
  WriteRegStr HKCU "${UNINSTKEY}" "QuietUninstallString" "$\"$INSTDIR\Uninstall.exe$\" /S"
  WriteRegStr HKCU "${UNINSTKEY}" "InstallLocation" "$INSTDIR"
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNINSTKEY}" "EstimatedSize" 14500
SectionEnd

Section "Uninstall"
  Call un.StopRunning
  Delete "$INSTDIR\PrismDesk.exe"
  Delete "$INSTDIR\scrcpy-server-v3.3.1.jar"
  Delete "$INSTDIR\prismdesk.ico"
  Delete "$INSTDIR\README.txt"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\THIRD-PARTY.txt"
  Delete "$INSTDIR\Uninstall.exe"
  Delete "$INSTDIR\platform-tools\adb.exe"
  Delete "$INSTDIR\platform-tools\AdbWinApi.dll"
  Delete "$INSTDIR\platform-tools\AdbWinUsbApi.dll"
  Delete "$INSTDIR\platform-tools\NOTICE.txt"
  RMDir "$INSTDIR\platform-tools"
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\${APPNAME}\${APPNAME}.lnk"
  Delete "$SMPROGRAMS\${APPNAME}\Uninstall ${APPNAME}.lnk"
  RMDir "$SMPROGRAMS\${APPNAME}"
  Delete "$DESKTOP\${APPNAME}.lnk"

  DeleteRegKey HKCU "${UNINSTKEY}"
  DeleteRegKey HKCU "Software\${APPNAME}"
SectionEnd
