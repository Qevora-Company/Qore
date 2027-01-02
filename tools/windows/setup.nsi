; The setup of Qore for Windows. `gather.sh` fills the folder that it packs.
;   makensis /DVERSION=1.1.0 /DFROM=<folder> /DOUT=<setup.exe> setup.nsi
Unicode true
!include MUI2.nsh
!include LogicLib.nsh
!include FileFunc.nsh

Name "Qore ${VERSION}"
OutFile "${OUT}"
; The all-users build uses a protected location and requires UAC elevation.
!ifdef ALL_USERS
  RequestExecutionLevel admin
  InstallDir "$PROGRAMFILES64\Qore"
  !define REGROOT HKLM
  !define PATH_SCOPE Machine
!else
  RequestExecutionLevel user
  InstallDir "$LOCALAPPDATA\Programs\Qore"
  InstallDirRegKey HKCU "Software\Qore" "Folder"
  !define REGROOT HKCU
  !define PATH_SCOPE User
!endif
SetCompressor /SOLID lzma
SetCompressorDictSize 64
ManifestDPIAware true
BrandingText "Qore ${VERSION}"
VIProductVersion "${VERSION}.0"
VIAddVersionKey ProductName "Qore"
VIAddVersionKey FileDescription "Qore and Qore Studio setup"
VIAddVersionKey FileVersion "${VERSION}"
VIAddVersionKey LegalCopyright "Qevora"

!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\Qore"
!define MUI_ICON "qore.ico"
!define MUI_UNICON "qore.ico"
!define MUI_WELCOMEFINISHPAGE_BITMAP "side.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "side.bmp"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_RIGHT
!define MUI_HEADERIMAGE_BITMAP "head.bmp"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TITLE "Get Qore and Qore Studio"
!ifdef ALL_USERS
!define MUI_WELCOMEPAGE_TEXT "Install Qore and Qore Studio for every Windows user. Qore is installed in Program Files and added to the system PATH."
!else
!define MUI_WELCOMEPAGE_TEXT "This puts everything on your computer that you need to make programs, websites and APIs with Qore: the language, Qore Studio, a C compiler for full speed, and Git.$\r$\n$\r$\nYou choose the folder. Nothing else has to be installed."
!endif
!define MUI_DIRECTORYPAGE_TEXT_TOP "Qore, Qore Studio and the tools they need go into this folder."
!define MUI_FINISHPAGE_TITLE "Qore is ready"
!define MUI_FINISHPAGE_TEXT "Open Qore Studio to make your first project. The command `qore` works in every terminal that you open from now on."
!ifndef ALL_USERS
!define MUI_FINISHPAGE_RUN "$INSTDIR\Qore Studio.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Open Qore Studio"
!endif

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${FROM}\LICENSE"
!insertmacro MUI_PAGE_COMPONENTS
!ifndef ALL_USERS
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE OwnFolder
!insertmacro MUI_PAGE_DIRECTORY
!endif
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

!ifdef ALL_USERS
Function .onInit
  SetShellVarContext all
  SetRegView 64
  ; Ignore /D: never put a shared PATH entry under a user-writable folder.
  StrCpy $INSTDIR "$PROGRAMFILES64\Qore"
  ${If} ${FileExists} "$INSTDIR\*.*"
  ${AndIfNot} ${FileExists} "$INSTDIR\uninstall-qore.exe"
    MessageBox MB_ICONSTOP "Program Files already contains a Qore folder that this installer does not own." /SD IDOK
    Abort
  ${EndIf}
FunctionEnd
Function un.onInit
  SetShellVarContext all
  SetRegView 64
  StrCpy $INSTDIR "$PROGRAMFILES64\Qore"
FunctionEnd
!endif

; A folder with other things in it gets a folder of its own inside, because
; uninstalling removes what is in the folder of Qore.
Function OwnFolder
  ${GetFileName} "$INSTDIR" $1
  ${If} ${FileExists} "$INSTDIR\*.*"
  ${AndIfNot} ${FileExists} "$INSTDIR\uninstall-qore.exe"
    ${DirState} "$INSTDIR" $0
    ${If} $0 == 1
      StrCpy $INSTDIR "$INSTDIR\Qore"
    ${EndIf}
  ${EndIf}
FunctionEnd

!macro REMOVE_FILES
  RMDir /r "$INSTDIR\studio"
  RMDir /r "$INSTDIR\cc"
  RMDir /r "$INSTDIR\git"
  RMDir /r "$INSTDIR\docs"
  RMDir /r "$INSTDIR\examples"
  RMDir /r "$INSTDIR\licenses"
  Delete "$INSTDIR\qore.exe"
  Delete "$INSTDIR\qorec.exe"
  Delete "$INSTDIR\Qore Studio.exe"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\path.ps1"
!macroend

Section "Qore and Qore Studio" Main
  SectionIn RO
!ifdef ALL_USERS
  StrCpy $INSTDIR "$PROGRAMFILES64\Qore"
!else
  ${If} ${Silent}
    Call OwnFolder
  ${EndIf}
!endif
  ; From an older version, so that no old file is left.
  ${If} ${FileExists} "$INSTDIR\uninstall-qore.exe"
    !insertmacro REMOVE_FILES
  ${EndIf}
  SetOutPath "$INSTDIR"
  File "${FROM}\qore.exe"
  File "${FROM}\qorec.exe"
  File "${FROM}\Qore Studio.exe"
  File "${FROM}\LICENSE"
  File "${FROM}\README.md"
  File "path.ps1"
  File /r "${FROM}\studio"
  File /r "${FROM}\docs"
  File /r "${FROM}\examples"
  File /r "${FROM}\licenses"
  WriteUninstaller "$INSTDIR\uninstall-qore.exe"

  WriteRegStr ${REGROOT} "Software\Qore" "Folder" "$INSTDIR"
  WriteRegStr ${REGROOT} "${UNINSTALL}" "DisplayName" "Qore"
  WriteRegStr ${REGROOT} "${UNINSTALL}" "DisplayVersion" "${VERSION}"
  WriteRegStr ${REGROOT} "${UNINSTALL}" "Publisher" "Qevora"
  WriteRegStr ${REGROOT} "${UNINSTALL}" "DisplayIcon" "$INSTDIR\Qore Studio.exe"
  WriteRegStr ${REGROOT} "${UNINSTALL}" "InstallLocation" "$INSTDIR"
  WriteRegStr ${REGROOT} "${UNINSTALL}" "URLInfoAbout" "https://github.com/Qevora-Company/Qore"
  WriteRegStr ${REGROOT} "${UNINSTALL}" "UninstallString" '"$INSTDIR\uninstall-qore.exe"'
  WriteRegStr ${REGROOT} "${UNINSTALL}" "QuietUninstallString" '"$INSTDIR\uninstall-qore.exe" /S'
  WriteRegDWORD ${REGROOT} "${UNINSTALL}" "NoModify" 1
  WriteRegDWORD ${REGROOT} "${UNINSTALL}" "NoRepair" 1

  SetOutPath "$INSTDIR"
  CreateShortcut "$SMPROGRAMS\Qore Studio.lnk" "$INSTDIR\Qore Studio.exe"
SectionEnd

Section "C compiler, for full speed" Compiler
  SetOutPath "$INSTDIR"
  File /r "${FROM}\cc"
SectionEnd

Section "Git, for GitHub" Git
  SetOutPath "$INSTDIR"
  File /r "${FROM}\git"
SectionEnd

Section "Icon on the desktop" Desktop
  SetOutPath "$INSTDIR"
  CreateShortcut "$DESKTOP\Qore Studio.lnk" "$INSTDIR\Qore Studio.exe"
SectionEnd

Section "`qore` in every terminal" Path
!ifdef ALL_USERS
  SectionIn RO
!endif
  ; Not with NSIS itself, which cuts a long PATH.
  nsExec::Exec '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\path.ps1" add "$INSTDIR" ${PATH_SCOPE}'
  Pop $0
  ${If} $0 != 0
    MessageBox MB_ICONSTOP "Could not update the ${PATH_SCOPE} PATH (error $0)." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=3000
SectionEnd

Section "Open folders with a right click" Menu
  WriteRegStr ${REGROOT} "Software\Classes\Directory\shell\QoreStudio" "" "Open in Qore Studio"
  WriteRegStr ${REGROOT} "Software\Classes\Directory\shell\QoreStudio" "Icon" "$INSTDIR\Qore Studio.exe"
  WriteRegStr ${REGROOT} "Software\Classes\Directory\shell\QoreStudio\command" "" '"$INSTDIR\Qore Studio.exe" "%1"'
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${Main} "The language, its library and Qore Studio."
  !insertmacro MUI_DESCRIPTION_TEXT ${Compiler} "Qore needs a C compiler to finish a program. Leave this on unless you have GCC or Clang."
  !insertmacro MUI_DESCRIPTION_TEXT ${Git} "Clone, pull and push in Qore Studio."
  !insertmacro MUI_DESCRIPTION_TEXT ${Desktop} "A shortcut to Qore Studio."
  !insertmacro MUI_DESCRIPTION_TEXT ${Path} "Adds Qore to the selected installation scope's PATH."
  !insertmacro MUI_DESCRIPTION_TEXT ${Menu} "Adds `Open in Qore Studio` to folders."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  ; Projects and settings of the person stay.
  nsExec::Exec '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\path.ps1" remove "$INSTDIR" ${PATH_SCOPE}'
  Pop $0
  ${If} $0 != 0
    MessageBox MB_ICONSTOP "Could not update the ${PATH_SCOPE} PATH (error $0)." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=3000
  !insertmacro REMOVE_FILES
  Delete "$INSTDIR\uninstall-qore.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Qore Studio.lnk"
  Delete "$DESKTOP\Qore Studio.lnk"
  DeleteRegKey ${REGROOT} "Software\Classes\Directory\shell\QoreStudio"
  DeleteRegKey ${REGROOT} "${UNINSTALL}"
  DeleteRegKey ${REGROOT} "Software\Qore"
SectionEnd
