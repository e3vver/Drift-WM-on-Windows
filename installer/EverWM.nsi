Unicode true
RequestExecutionLevel user
ManifestDPIAware true
SetCompressor zlib
!include "MUI2.nsh"
!include "x64.nsh"
!define APPKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\EverWM"
!define RUNKEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define BASE "..\target\package"
Name "EverWM"
OutFile "..\dist\EverWM-0.2.4-Setup-x64.exe"
InstallDir "$LOCALAPPDATA\Programs\EverWM"
VIProductVersion "0.2.4.0"
VIAddVersionKey "ProductName" "EverWM"
VIAddVersionKey "CompanyName" "e3vver"
VIAddVersionKey "LegalCopyright" "Copyright (c) 2026 e3vver"
VIAddVersionKey "FileDescription" "EverWM Setup"
VIAddVersionKey "ProductVersion" "0.2.4"
VIAddVersionKey "FileVersion" "0.2.4.0"
!define MUI_ICON "..\EverWM.ico"
!define MUI_UNICON "..\EverWM.ico"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TITLE "EverWM 0.2.4  /  Windows x64"
!define MUI_WELCOMEPAGE_TEXT "Установка для текущего пользователя в $INSTDIR.$\r$\n$\r$\nПеред обновлением закройте EverWM через меню в трее.$\r$\n$\r$\nПри первом запуске EverWM включает автозагрузку в трей. Её можно отключить в настройках панели задач. Во время работы меняются привязка окон и видимость панели Windows. Выход возвращает исходные настройки."
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "..\LICENSE"
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\EverWM.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Открыть EverWM"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Russian"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP|MB_OK "Требуется 64-разрядная Windows." /SD IDOK
    Abort
  ${EndIf}
FunctionEnd

Section "EverWM"
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  SetOverwrite on
  File "${BASE}\EverWM.exe"
  File "${BASE}\LICENSE"
  File "${BASE}\README.md"
  SetOutPath "$INSTDIR\licenses"
  File "${BASE}\licenses\*.*"
  SetOutPath "$INSTDIR\docs"
  File "${BASE}\docs\*.*"
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$SMPROGRAMS\EverWM.lnk" "$INSTDIR\EverWM.exe"
  WriteRegStr HKCU "${APPKEY}" "DisplayName" "EverWM"
  WriteRegStr HKCU "${APPKEY}" "DisplayVersion" "0.2.4"
  WriteRegStr HKCU "${APPKEY}" "Publisher" "e3vver"
  WriteRegStr HKCU "${APPKEY}" "DisplayIcon" "$INSTDIR\EverWM.exe"
  WriteRegStr HKCU "${APPKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${APPKEY}" "URLInfoAbout" "https://github.com/e3vver/Drift-WM-on-Windows"
  WriteRegStr HKCU "${APPKEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${APPKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${APPKEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  ClearErrors
  Delete "$INSTDIR\EverWM.exe"
  IfErrors 0 +3
    MessageBox MB_ICONSTOP|MB_OK "Завершите EverWM через трей и повторите удаление." /SD IDOK
    Abort
  ReadRegStr $0 HKCU "${RUNKEY}" "EverWM"
  StrCmp $0 '"$INSTDIR\EverWM.exe" --tray' 0 +2
    DeleteRegValue HKCU "${RUNKEY}" "EverWM"
  DeleteRegKey HKCU "${APPKEY}"
  Delete "$SMPROGRAMS\EverWM.lnk"
  Delete "$INSTDIR\Uninstall.exe"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\README.md"
  !include "..\target\remove-files.nsh"
  RMDir "$INSTDIR\docs"
  RMDir "$INSTDIR\licenses"
  RMDir "$INSTDIR"
SectionEnd
