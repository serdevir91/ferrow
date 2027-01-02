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

  ; Browser registration (Default apps list, "Open with"); Ferrow writes the same keys at start.
  !define CLIENT "Software\Clients\StartMenuInternet\Ferrow"
  WriteRegStr HKCU "${CLIENT}" "" "Ferrow"
  WriteRegStr HKCU "${CLIENT}\DefaultIcon" "" '"$INSTDIR\ferrow.exe",-1'
  WriteRegStr HKCU "${CLIENT}\shell\open\command" "" '"$INSTDIR\ferrow.exe"'
  WriteRegStr HKCU "${CLIENT}\Capabilities" "ApplicationName" "Ferrow"
  WriteRegStr HKCU "${CLIENT}\Capabilities" "ApplicationDescription" "Fast, private browser with built-in ad blocking."
  WriteRegStr HKCU "${CLIENT}\Capabilities" "ApplicationIcon" '"$INSTDIR\ferrow.exe",-1'
  WriteRegStr HKCU "${CLIENT}\Capabilities\StartMenu" "StartMenuInternet" "Ferrow"
  WriteRegStr HKCU "${CLIENT}\Capabilities\URLAssociations" "http" "FerrowURL"
  WriteRegStr HKCU "${CLIENT}\Capabilities\URLAssociations" "https" "FerrowURL"
  WriteRegStr HKCU "${CLIENT}\Capabilities\URLAssociations" "magnet" "FerrowURL"
  ; Each file type has its own class with its own name and icon (icon numbers: desktop/build.rs; same list: desktop/src/system.rs).
  !macro FERROW_TYPE CLASS NAME ID
    WriteRegStr HKCU "Software\Classes\${CLASS}" "" "${NAME}"
    WriteRegStr HKCU "Software\Classes\${CLASS}\DefaultIcon" "" '"$INSTDIR\ferrow.exe",-${ID}'
    WriteRegStr HKCU "Software\Classes\${CLASS}\shell\open\command" "" '"$INSTDIR\ferrow.exe" "%1"'
  !macroend
  !macro FERROW_EXT EXT CLASS
    WriteRegStr HKCU "${CLIENT}\Capabilities\FileAssociations" "${EXT}" "${CLASS}"
    WriteRegStr HKCU "Software\Classes\${EXT}\OpenWithProgids" "${CLASS}" ""
  !macroend
  !insertmacro FERROW_TYPE "FerrowPDF" "PDF document" 112
  !insertmacro FERROW_TYPE "FerrowWeb" "HTML document" 113
  !insertmacro FERROW_TYPE "FerrowSVG" "SVG image" 114
  !insertmacro FERROW_TYPE "FerrowTorrent" "Torrent file" 115
  !insertmacro FERROW_EXT ".pdf" "FerrowPDF"
  !insertmacro FERROW_EXT ".htm" "FerrowWeb"
  !insertmacro FERROW_EXT ".html" "FerrowWeb"
  !insertmacro FERROW_EXT ".xhtml" "FerrowWeb"
  !insertmacro FERROW_EXT ".svg" "FerrowSVG"
  !insertmacro FERROW_EXT ".torrent" "FerrowTorrent"
  ; FerrowHTML was the one class of all types up to 0.0.35. Types the user gave to Ferrow then still point to it, so it
  ; stays. It can have only one icon: the PDF one when PDFs point to it. Without a name Explorer goes by the ending.
  WriteRegStr HKCU "Software\Classes\FerrowHTML\shell\open\command" "" '"$INSTDIR\ferrow.exe" "%1"'
  DeleteRegValue HKCU "Software\Classes\FerrowHTML" ""
  ; Asked from Windows (ASSOCSTR_PROGID = 20): the UserChoice key in the registry can be an outdated one.
  StrCpy $0 ""
  System::Call 'shlwapi::AssocQueryStringW(i 0, i 20, w ".pdf", p 0, w .r0, *i ${NSIS_MAX_STRLEN}) i'
  ${If} $0 == "FerrowHTML"
    WriteRegStr HKCU "Software\Classes\FerrowHTML\DefaultIcon" "" '"$INSTDIR\ferrow.exe",-112'
  ${Else}
    WriteRegStr HKCU "Software\Classes\FerrowHTML\DefaultIcon" "" '"$INSTDIR\ferrow.exe",-113'
  ${EndIf}
  WriteRegStr HKCU "Software\RegisteredApplications" "Ferrow" "${CLIENT}\Capabilities"
  WriteRegStr HKCU "Software\Classes\FerrowURL" "" "Ferrow URL"
  WriteRegStr HKCU "Software\Classes\FerrowURL" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\FerrowURL\DefaultIcon" "" '"$INSTDIR\ferrow.exe",-1'
  WriteRegStr HKCU "Software\Classes\FerrowURL\shell\open\command" "" '"$INSTDIR\ferrow.exe" "%1"'
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'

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
  DeleteRegKey HKCU "Software\Clients\StartMenuInternet\Ferrow"
  DeleteRegValue HKCU "Software\RegisteredApplications" "Ferrow"
  DeleteRegKey HKCU "Software\Classes\FerrowURL"
  DeleteRegKey HKCU "Software\Classes\FerrowHTML"
  !macro FERROW_UNTYPE CLASS
    DeleteRegKey HKCU "Software\Classes\${CLASS}"
  !macroend
  !macro FERROW_UNEXT EXT CLASS
    DeleteRegValue HKCU "Software\Classes\${EXT}\OpenWithProgids" "${CLASS}"
    DeleteRegValue HKCU "Software\Classes\${EXT}\OpenWithProgids" "FerrowHTML"
  !macroend
  !insertmacro FERROW_UNTYPE "FerrowPDF"
  !insertmacro FERROW_UNTYPE "FerrowWeb"
  !insertmacro FERROW_UNTYPE "FerrowSVG"
  !insertmacro FERROW_UNTYPE "FerrowTorrent"
  !insertmacro FERROW_UNEXT ".pdf" "FerrowPDF"
  !insertmacro FERROW_UNEXT ".htm" "FerrowWeb"
  !insertmacro FERROW_UNEXT ".html" "FerrowWeb"
  !insertmacro FERROW_UNEXT ".xhtml" "FerrowWeb"
  !insertmacro FERROW_UNEXT ".svg" "FerrowSVG"
  !insertmacro FERROW_UNEXT ".torrent" "FerrowTorrent"
  ; MCP server entries other apps (Claude Code / Desktop) keep pointing at ferrow.exe: they fail cleanly.
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
  ; Browsing data, session and downloaded filter lists stay in %LOCALAPPDATA%\Ferrow.
SectionEnd
