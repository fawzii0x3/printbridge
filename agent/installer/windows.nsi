; PrintBridge installer for Windows: per user, no administrator rights.
;
;   makensis /DVERSION=x.y.z /DSOURCE=<folder> /DOUTFILE=<installer.exe> windows.nsi
;
; <folder> holds printbridge-agent.exe and binaries\ with SumatraPDF.exe and its
; notice. SOURCE and OUTFILE must be absolute.

Unicode true
!include "MUI2.nsh"

!define NAME "PrintBridge"
!define EXE "printbridge-agent.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${NAME}"

Name "${NAME}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\${NAME}"
RequestExecutionLevel user
SetCompressor /SOLID lzma

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${NAME}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${NAME} Setup"
VIAddVersionKey "LegalCopyright" "MIT License"

!define MUI_ICON "..\icons\icon.ico"
!define MUI_UNICON "..\icons\icon.ico"
; A silent install (/S) skips this page and starts nothing.
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; A running agent keeps its executable locked.
!macro StopAgent
  nsExec::Exec '"$SYSDIR\taskkill.exe" /F /IM ${EXE}'
  Pop $0
  Sleep 500
!macroend

Section
  !insertmacro StopAgent

  SetOutPath "$INSTDIR\binaries"
  File "${SOURCE}\binaries\SumatraPDF.exe"
  File "${SOURCE}\binaries\SumatraPDF-NOTICE.txt"

  ; Last, so the shortcut starts in the install folder.
  SetOutPath "$INSTDIR"
  File "${SOURCE}\${EXE}"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\${NAME}.lnk" "$INSTDIR\${EXE}"

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${EXE}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "PrintBridge Contributors"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  !insertmacro StopAgent

  Delete "$INSTDIR\${EXE}"
  Delete "$INSTDIR\binaries\SumatraPDF.exe"
  Delete "$INSTDIR\binaries\SumatraPDF-NOTICE.txt"
  RMDir "$INSTDIR\binaries"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${NAME}.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"

  ; The agent registers itself to start at login when it runs. Remove that
  ; entry too, so nothing is left pointing at a deleted file.
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${NAME}"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "${NAME}"
SectionEnd
