Unicode true
!include "MUI2.nsh"
Name "ProjectLauncher"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\ProjectLauncher"
RequestExecutionLevel user
SetCompressor /SOLID lzma
!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"
Section "ProjectLauncher"
  SetOutPath "$INSTDIR"
  File /r "${SOURCE}\*"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateDirectory "$SMPROGRAMS\ProjectLauncher"
  CreateShortcut "$SMPROGRAMS\ProjectLauncher\ProjectLauncher.lnk" "$INSTDIR\project-launcher.exe"
  CreateShortcut "$SMPROGRAMS\ProjectLauncher\卸载.lnk" "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectLauncher" "DisplayName" "ProjectLauncher"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectLauncher" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectLauncher" "UninstallString" '"$INSTDIR\Uninstall.exe"'
SectionEnd
Section "Uninstall"
  Delete "$INSTDIR\project-launcher.exe"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\legal"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\ProjectLauncher\ProjectLauncher.lnk"
  Delete "$SMPROGRAMS\ProjectLauncher\卸载.lnk"
  RMDir "$SMPROGRAMS\ProjectLauncher"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectLauncher"
SectionEnd
