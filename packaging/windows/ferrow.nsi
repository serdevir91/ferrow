; Ferrow installer for Windows (NSIS 3). Per-user install, no admin rights needed.
;   makensis -DVERSION=0.0.1-beta -DNUMVER=0.0.1.0 -DSRC=<dir> -DICON=<ferrow.ico> -DOUTFILE=<setup.exe> ferrow.nsi
; <dir> holds ferrow.exe, WebView2Loader.dll, README.txt and lists\*.txt.
; Silent install: setup.exe /S   (in-app update: /S /UPDATE also restarts Ferrow)

Unicode true
!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

Name "Ferrow"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\Ferrow"
InstallDirRegKey HKCU "Software\Ferrow" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
BrandingText "Ferrow ${VERSION}"

VIProductVersion "${NUMVER}"
VIAddVersionKey "ProductName" "Ferrow"
VIAddVersionKey "CompanyName" "Erdevir Labs"
VIAddVersionKey "FileDescription" "Ferrow browser setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "MIT License"

!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Ferrow"
!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TITLE "Install Ferrow ${VERSION}"
!define MUI_WELCOMEPAGE_TEXT "Ferrow is a fast, light browser with built-in ad and tracker blocking.$\r$\n$\r$\nThis is a beta. It uses the Microsoft Edge WebView2 runtime that comes with Windows 10 and 11.$\r$\n$\r$\nClick Install to continue."
!define MUI_FINISHPAGE_RUN "$INSTDIR\ferrow.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Start Ferrow"
!define MUI_FINISHPAGE_LINK "Project page"
!define MUI_FINISHPAGE_LINK_LOCATION "https://github.com/serdevir91/ferrow"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "Ferrow" SecMain
  SetShellVarContext current
  nsExec::Exec 'taskkill /IM ferrow.exe /F'
  Pop $0
  Sleep 400

  SetOutPath "$INSTDIR"
  SetOverwrite on
  File "${SRC}\ferrow.exe"
  File "${SRC}\WebView2Loader.dll"
  File "/oname=README.txt" "${SRC}\README.txt"
  File "/oname=ferrow.ico" "${ICON}"
  SetOutPath "$INSTDIR\lists"
  File "${SRC}\lists\*.txt"
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall Ferrow.exe"

  CreateShortCut "$SMPROGRAMS\Ferrow.lnk" "$INSTDIR\ferrow.exe" "" "$INSTDIR\ferrow.ico" 0
  CreateShortCut "$DESKTOP\Ferrow.lnk" "$INSTDIR\ferrow.exe" "" "$INSTDIR\ferrow.ico" 0

  WriteRegStr HKCU "Software\Ferrow" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "Ferrow"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "Erdevir Labs"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\ferrow.ico"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "URLInfoAbout" "https://github.com/serdevir91/ferrow"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall Ferrow.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall Ferrow.exe" /S'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" "$0"

  ; In-app update (setup.exe /S /UPDATE): start Ferrow again. Plain /S does not.
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/UPDATE" $R1
  ${IfNot} ${Errors}
    Exec '"$INSTDIR\ferrow.exe"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  nsExec::Exec 'taskkill /IM ferrow.exe /F'
  Pop $0
  Sleep 400
  Delete "$INSTDIR\ferrow.exe"
  Delete "$INSTDIR\WebView2Loader.dll"
  Delete "$INSTDIR\README.txt"
  Delete "$INSTDIR\ferrow.ico"
  Delete "$INSTDIR\lists\*.txt"
  RMDir "$INSTDIR\lists"
  Delete "$INSTDIR\Uninstall Ferrow.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Ferrow.lnk"
  Delete "$DESKTOP\Ferrow.lnk"
  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegKey HKCU "Software\Ferrow"
  ; Browsing data, session and downloaded filter lists stay in %LOCALAPPDATA%\Ferrow.
SectionEnd
