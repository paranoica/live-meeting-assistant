Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "Sections.nsh"

!ifndef VERSION
  !error "pass /DVERSION=x.y.z"
!endif
!ifndef BIN
  !error "pass /DBIN=<folder with lma-desktop.exe and its DLLs>"
!endif
!ifndef OUT
  !error "pass /DOUT=<folder for the setup exe>"
!endif

!define PRODUCT "sidepanel"
!define EXE "lma-desktop.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCT}"
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define WEBVIEW2_ID "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"

Name "${PRODUCT}"
OutFile "${OUT}/${PRODUCT}-${VERSION}-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\${PRODUCT}"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"

!define MUI_ICON "sidepanel.ico"
!define MUI_UNICON "sidepanel.ico"
!define MUI_ABORTWARNING
!define MUI_COMPONENTSPAGE_NODESC
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"

!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Russian"

LangString APP_SECTION ${LANG_ENGLISH} "sidepanel"
LangString APP_SECTION ${LANG_RUSSIAN} "sidepanel"
LangString AUTOSTART_SECTION ${LANG_ENGLISH} "Start with Windows"
LangString AUTOSTART_SECTION ${LANG_RUSSIAN} "Запускать вместе с Windows"
LangString WEBVIEW2_FAILED ${LANG_ENGLISH} "Microsoft Edge WebView2 could not be installed. sidepanel needs it to show its windows; install it from microsoft.com and start sidepanel again."
LangString WEBVIEW2_FAILED ${LANG_RUSSIAN} "Не удалось установить Microsoft Edge WebView2. Без него sidepanel не покажет окна: установите его с microsoft.com и запустите sidepanel снова."

VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductName" "${PRODUCT}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileDescription" "${PRODUCT} setup"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "LegalCopyright" "sidepanel authors"

!macro StopApp
  ${If} ${FileExists} "$INSTDIR\${EXE}"
    ReadEnvStr $2 USERNAME
    StrCpy $1 0
    ${Do}
      nsExec::Exec 'cmd /c tasklist /FI "IMAGENAME eq ${EXE}" /FI "USERNAME eq $2" /NH | find /I "${EXE}"'
      Pop $0
      ${If} $0 != 0
      ${OrIf} $1 >= 28
        ${Break}
      ${EndIf}
      ${If} $1 == 0
        nsExec::Exec '"$INSTDIR\${EXE}" quit'
        Pop $3
      ${EndIf}
      Sleep 250
      IntOp $1 $1 + 1
    ${Loop}
    ${If} $0 == 0
      nsExec::Exec 'taskkill /F /T /FI "USERNAME eq $2" /IM ${EXE}'
      Pop $0
    ${EndIf}
  ${EndIf}
!macroend

Function WebView2Present
  ReadRegStr $0 HKLM "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\${WEBVIEW2_ID}" "pv"
  ${If} $0 == ""
  ${OrIf} $0 == "0.0.0.0"
    ReadRegStr $0 HKCU "Software\Microsoft\EdgeUpdate\Clients\${WEBVIEW2_ID}" "pv"
  ${EndIf}
  ${If} $0 == "0.0.0.0"
    StrCpy $0 ""
  ${EndIf}
FunctionEnd

Section "!$(APP_SECTION)" SecApp
  SectionIn RO
  !insertmacro StopApp
  SetOutPath "$INSTDIR"
  File "${BIN}/${EXE}"
  File "${BIN}/onnxruntime.dll"
  File "${BIN}/onnxruntime_providers_shared.dll"
  File "${BIN}/sherpa-onnx-c-api.dll"
  File "${BIN}/sherpa-onnx-cxx-api.dll"
  File "sidepanel.ico"
  File "OFL-Inter.txt"
  File "OFL-IBMPlexMono.txt"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateShortcut "$SMPROGRAMS\${PRODUCT}.lnk" "$INSTDIR\${EXE}" "" "$INSTDIR\sidepanel.ico"

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${PRODUCT}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "sidepanel authors"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\sidepanel.ico"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  SectionGetSize ${SecApp} $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0

  DeleteRegValue HKCU "${RUN_KEY}" "${PRODUCT}"

  Call WebView2Present
  ${If} $0 == ""
    InitPluginsDir
    SetOutPath "$PLUGINSDIR"
    File "MicrosoftEdgeWebview2Setup.exe"
    ExecWait '"$PLUGINSDIR\MicrosoftEdgeWebview2Setup.exe" /silent /install' $1
    SetOutPath "$INSTDIR"
    Call WebView2Present
    ${If} $0 == ""
      MessageBox MB_ICONEXCLAMATION|MB_OK "$(WEBVIEW2_FAILED)" /SD IDOK
    ${EndIf}
  ${EndIf}
SectionEnd

Section /o "$(AUTOSTART_SECTION)" SecAutostart
  WriteRegStr HKCU "${RUN_KEY}" "${PRODUCT}" '"$INSTDIR\${EXE}"'
SectionEnd

Function .onInit
  ReadRegStr $0 HKCU "${RUN_KEY}" "${PRODUCT}"
  ${If} $0 != ""
    !insertmacro SelectSection ${SecAutostart}
  ${EndIf}
FunctionEnd

Section "Uninstall"
  !insertmacro StopApp
  DeleteRegValue HKCU "${RUN_KEY}" "${PRODUCT}"
  Delete "$SMPROGRAMS\${PRODUCT}.lnk"
  Delete "$INSTDIR\${EXE}"
  Delete "$INSTDIR\onnxruntime.dll"
  Delete "$INSTDIR\onnxruntime_providers_shared.dll"
  Delete "$INSTDIR\sherpa-onnx-c-api.dll"
  Delete "$INSTDIR\sherpa-onnx-cxx-api.dll"
  Delete "$INSTDIR\sidepanel.ico"
  Delete "$INSTDIR\OFL-Inter.txt"
  Delete "$INSTDIR\OFL-IBMPlexMono.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir /r "$INSTDIR\${EXE}.WebView2"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
