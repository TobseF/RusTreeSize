; NSIS installer for RusTreeSize. Run via packaging/build-windows.sh (sets the defines).
Unicode true
!include "MUI2.nsh"

!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\rustreesize"

!define PROGID "RusTreeSize.Snapshot"
; Explorer thumbnail handler, same CLSID as in thumbs/src/lib.rs
!define THUMB_CLSID "{7B1E4A52-9C3D-4F8E-A6B1-2D5C8E0F4A93}"
!define THUMB_IID "{E357FCCD-A995-4576-B01F-234630154E96}"
!define APPROVED "Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Approved"

Name "RusTreeSize ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$PROGRAMFILES64\rustreesize"
InstallDirRegKey HKLM "${UNINSTKEY}" "InstallLocation"
RequestExecutionLevel admin
SetCompressor /SOLID lzma

VIProductVersion "${VERSION4}"
VIAddVersionKey "ProductName" "RusTreeSize"
VIAddVersionKey "FileDescription" "RusTreeSize Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "RusTreeSize"

!define MUI_ICON "${SRCDIR}/gui/assets/rustreesize.ico"
!define MUI_UNICON "${SRCDIR}/gui/assets/rustreesize.ico"
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION LaunchApp

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "German"

; start without the installer's admin rights (via Explorer)
Function LaunchApp
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\rustreesize-gui.exe"'
FunctionEnd

; tell Explorer about changed file types (SHCNE_ASSOCCHANGED)
!macro REFRESHSHELL un
Function ${un}RefreshShell
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
FunctionEnd
!macroend
!insertmacro REFRESHSHELL ""
!insertmacro REFRESHSHELL "un."

Section
  SetRegView 64
  SetShellVarContext all
  SetOutPath "$INSTDIR"
  ; deliberately without rustreesize.ini: when installed, settings live in %USERPROFILE%\.rustreesize
  File "${BINDIR}/rustreesize.exe"
  File "${BINDIR}/rustreesize-gui.exe"
  File "${SRCDIR}/README.md"
  ; Explorer may still hold the old DLL: move it aside, it is removed after the next restart
  Delete "$INSTDIR\rustreesize_thumbs.old"
  Rename "$INSTDIR\rustreesize_thumbs.dll" "$INSTDIR\rustreesize_thumbs.old"
  Delete /REBOOTOK "$INSTDIR\rustreesize_thumbs.old"
  File "${BINDIR}/rustreesize_thumbs.dll"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\rustreesize.lnk" "$INSTDIR\rustreesize-gui.exe"
  WriteRegStr HKLM "${UNINSTKEY}" "DisplayName" "RusTreeSize"
  WriteRegStr HKLM "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNINSTKEY}" "DisplayIcon" "$INSTDIR\rustreesize-gui.exe"
  WriteRegStr HKLM "${UNINSTKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${UNINSTKEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKLM "${UNINSTKEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINSTKEY}" "NoRepair" 1
  ; associate snapshot files (.trsnp) with the GUI
  WriteRegStr HKLM "Software\Classes\.trsnp" "" "${PROGID}"
  WriteRegStr HKLM "Software\Classes\${PROGID}" "" "RusTreeSize Snapshot"
  WriteRegStr HKLM "Software\Classes\${PROGID}\DefaultIcon" "" "$INSTDIR\rustreesize-gui.exe,0"
  WriteRegStr HKLM "Software\Classes\${PROGID}\shell\open\command" "" '"$INSTDIR\rustreesize-gui.exe" "%1"'
  ; show the thumbnail stored in the snapshot instead of the file icon (without an icon overlay)
  WriteRegStr HKLM "Software\Classes\CLSID\${THUMB_CLSID}" "" "RusTreeSize Thumbnail Handler"
  WriteRegStr HKLM "Software\Classes\CLSID\${THUMB_CLSID}\InprocServer32" "" "$INSTDIR\rustreesize_thumbs.dll"
  WriteRegStr HKLM "Software\Classes\CLSID\${THUMB_CLSID}\InprocServer32" "ThreadingModel" "Apartment"
  WriteRegStr HKLM "Software\Classes\.trsnp\ShellEx\${THUMB_IID}" "" "${THUMB_CLSID}"
  WriteRegStr HKLM "Software\Classes\${PROGID}" "TypeOverlay" ""
  WriteRegStr HKLM "${APPROVED}" "${THUMB_CLSID}" "RusTreeSize Thumbnail Handler"
  Call RefreshShell
SectionEnd

; settings and snapshots in the user profile are kept
Section "Uninstall"
  SetRegView 64
  SetShellVarContext all
  Delete "$INSTDIR\rustreesize.exe"
  Delete "$INSTDIR\rustreesize-gui.exe"
  Delete "$INSTDIR\README.md"
  Delete /REBOOTOK "$INSTDIR\rustreesize_thumbs.dll"
  Delete /REBOOTOK "$INSTDIR\rustreesize_thumbs.old"
  DeleteRegKey HKLM "Software\Classes\CLSID\${THUMB_CLSID}"
  DeleteRegValue HKLM "${APPROVED}" "${THUMB_CLSID}"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\rustreesize.lnk"
  DeleteRegKey HKLM "${UNINSTKEY}"
  DeleteRegKey HKLM "Software\Classes\${PROGID}"
  ; remove the extension only if it still points to us
  ReadRegStr $0 HKLM "Software\Classes\.trsnp" ""
  StrCmp $0 "${PROGID}" 0 +2
    DeleteRegKey HKLM "Software\Classes\.trsnp"
  Call un.RefreshShell
SectionEnd
