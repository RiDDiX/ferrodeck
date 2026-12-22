Unicode true
RequestExecutionLevel user
ManifestDPIAware true
SetCompressor /SOLID lzma
!include "MUI2.nsh"
!include "x64.nsh"

!if "${ARCH}" == "x86_64"
  !define CPU "x64"
  !define NATIVE '${IsNativeAMD64}'
!else if "${ARCH}" == "arm64"
  !define CPU "ARM64"
  !define NATIVE '${IsNativeARM64}'
!else
  !error "ARCH must be x86_64 or arm64."
!endif

!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\FerroDeck"
Name "FerroDeck"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\FerroDeck"
BrandingText "FerroDeck ${VERSION}  ·  Windows ${CPU}"

!define MUI_ICON "..\apps\desktop\FerroDeck.ico"
!define MUI_UNICON "${MUI_ICON}"
!define MUI_LANGDLL_ALLLANGUAGES
!define MUI_LANGDLL_WINDOWTITLE "FerroDeck"
!define MUI_LANGDLL_INFO "$(ChooseLanguage)"
!define MUI_LANGDLL_REGISTRY_ROOT HKCU
!define MUI_LANGDLL_REGISTRY_KEY "${KEY}"
!define MUI_LANGDLL_REGISTRY_VALUENAME "InstallerLanguage"
!define MUI_CUSTOMFUNCTION_GUIINIT CheckArchitecture
!insertmacro MUI_RESERVEFILE_LANGDLL
!define MUI_PAGE_HEADER_TEXT "$(InstallTitle)"
!define MUI_PAGE_HEADER_SUBTEXT "Windows ${CPU}  ·  ${VERSION}"
!define MUI_DIRECTORYPAGE_TEXT_TOP "$(DirectoryInfo)"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\ferrodeck.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "German"
!insertmacro MUI_LANGUAGE "Russian"

LangString ChooseLanguage ${LANG_ENGLISH} "Choose your language."
LangString ChooseLanguage ${LANG_GERMAN} "Wählen Sie Ihre Sprache."
LangString ChooseLanguage ${LANG_RUSSIAN} "Выберите язык."

LangString InstallTitle ${LANG_ENGLISH} "Install FerroDeck"
LangString InstallTitle ${LANG_GERMAN} "FerroDeck installieren"
LangString InstallTitle ${LANG_RUSSIAN} "Установка FerroDeck"

LangString DirectoryInfo ${LANG_ENGLISH} "FerroDeck will be installed for your account only, with shortcuts in the Start menu and on the desktop.$\r$\n$\r$\nClose the player before installing. Your playlists and settings will be preserved."
LangString DirectoryInfo ${LANG_GERMAN} "Die Installation gilt nur für Ihr Benutzerkonto. FerroDeck erstellt Verknüpfungen im Startmenü und auf dem Desktop.$\r$\n$\r$\nSchließen Sie den Player vor der Installation. Playlists und Einstellungen bleiben erhalten."
LangString DirectoryInfo ${LANG_RUSSIAN} "FerroDeck будет установлен только для вашей учётной записи. Ярлыки появятся в меню «Пуск» и на рабочем столе.$\r$\n$\r$\nПеред установкой закройте проигрыватель. Плейлисты и настройки сохранятся."

LangString WrongCPU ${LANG_ENGLISH} "This package requires Windows ${CPU}. Choose the package for your processor."
LangString WrongCPU ${LANG_GERMAN} "Dieses Paket benötigt Windows ${CPU}. Wählen Sie das Paket für Ihren Prozessor."
LangString WrongCPU ${LANG_RUSSIAN} "Для этого пакета требуется Windows ${CPU}. Выберите пакет для вашего процессора."

LangString InstalledElsewhere ${LANG_ENGLISH} "FerroDeck is already installed in $0. Uninstall it before choosing another folder."
LangString InstalledElsewhere ${LANG_GERMAN} "FerroDeck ist bereits unter $0 installiert. Deinstallieren Sie es vor einem Ordnerwechsel."
LangString InstalledElsewhere ${LANG_RUSSIAN} "FerroDeck уже установлен в папке $0. Удалите программу, прежде чем выбрать другую папку."

LangString FilesExist ${LANG_ENGLISH} "The selected folder contains files with the same names. Choose an empty folder."
LangString FilesExist ${LANG_GERMAN} "Der gewählte Ordner enthält gleichnamige Dateien. Wählen Sie einen leeren Ordner."
LangString FilesExist ${LANG_RUSSIAN} "В выбранной папке уже есть файлы с такими именами. Выберите пустую папку."

LangString ShortcutExists ${LANG_ENGLISH} "A shortcut named FerroDeck already exists. Rename it before installing."
LangString ShortcutExists ${LANG_GERMAN} "Eine Verknüpfung namens FerroDeck ist bereits vorhanden. Benennen Sie diese vor der Installation um."
LangString ShortcutExists ${LANG_RUSSIAN} "Ярлык FerroDeck уже существует. Переименуйте его перед установкой."

LangString un.ClosePlayer ${LANG_ENGLISH} "Close FerroDeck and run the uninstaller again."
LangString un.ClosePlayer ${LANG_GERMAN} "Schließen Sie FerroDeck und starten Sie die Deinstallation erneut."
LangString un.ClosePlayer ${LANG_RUSSIAN} "Закройте FerroDeck и повторите удаление."

Function CheckArchitecture
  ${IfNot} ${NATIVE}
    MessageBox MB_OK|MB_ICONSTOP "$(WrongCPU)" /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}
FunctionEnd

Function .onInit
  !insertmacro MUI_LANGDLL_DISPLAY
  ; NSIS activates the chosen language after .onInit. Silent installs skip .onGUIInit.
  ${If} ${Silent}
    Call CheckArchitecture
  ${EndIf}
  ReadRegStr $0 HKCU "${KEY}" "InstallLocation"
  ${If} $0 != ""
    StrCpy $INSTDIR $0
  ${EndIf}
FunctionEnd

Function un.onInit
  !insertmacro MUI_UNGETLANGUAGE
FunctionEnd

Section "FerroDeck"
  ReadRegStr $0 HKCU "${KEY}" "InstallLocation"
  ${If} $0 != ""
  ${AndIf} $0 != $INSTDIR
    MessageBox MB_OK|MB_ICONSTOP "$(InstalledElsewhere)" /SD IDOK
    Abort
  ${EndIf}
  ${If} $0 == ""
    ${If} ${FileExists} "$INSTDIR\ferrodeck.exe"
    ${OrIf} ${FileExists} "$INSTDIR\Uninstall.exe"
    ${OrIf} ${FileExists} "$INSTDIR\OFL.txt"
    ${OrIf} ${FileExists} "$INSTDIR\OPUS.txt"
      MessageBox MB_OK|MB_ICONSTOP "$(FilesExist)" /SD IDOK
      Abort
    ${EndIf}
    ${If} ${FileExists} "$DESKTOP\FerroDeck.lnk"
    ${OrIf} ${FileExists} "$SMPROGRAMS\FerroDeck.lnk"
      MessageBox MB_OK|MB_ICONSTOP "$(ShortcutExists)" /SD IDOK
      Abort
    ${EndIf}
  ${EndIf}
  SetOutPath "$INSTDIR"
  File /oname=ferrodeck.exe "${PAYLOAD}"
  File "..\apps\desktop\fonts\OFL.txt"
  File "..\apps\desktop\fonts\OPUS.txt"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$SMPROGRAMS\FerroDeck.lnk" "$INSTDIR\ferrodeck.exe"
  CreateShortcut "$DESKTOP\FerroDeck.lnk" "$INSTDIR\ferrodeck.exe"
  WriteRegStr HKCU "${KEY}" "DisplayName" "FerroDeck"
  WriteRegStr HKCU "${KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\ferrodeck.exe"
  WriteRegStr HKCU "${KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  ReadRegStr $0 HKCU "${KEY}" "InstallLocation"
  ${If} $0 != $INSTDIR
    Abort
  ${EndIf}
  ClearErrors
  Delete "$INSTDIR\ferrodeck.exe"
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONSTOP "$(un.ClosePlayer)" /SD IDOK
    Abort
  ${EndIf}
  Delete "$SMPROGRAMS\FerroDeck.lnk"
  Delete "$DESKTOP\FerroDeck.lnk"
  Delete "$INSTDIR\OFL.txt"
  Delete "$INSTDIR\OPUS.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${KEY}"
SectionEnd
