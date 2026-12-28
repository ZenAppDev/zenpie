Unicode true
ManifestDPIAware true
SetCompressor /SOLID lzma
RequestExecutionLevel user

!define APP_NAME "ZenPie"
!define APP_PUBLISHER "ZenAppDev"
!define APP_URL "https://zenappdev.com/"
!define GUI_EXE "zenpie-gui.exe"
!define GATEWAY_EXE "zenpie.exe"
!define LEGACY_INSTALL_DIR "$LOCALAPPDATA\Programs\ZenPie"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\ZenPie"
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define IMAGE_FILE_MACHINE_AMD64 34404
!define IMAGE_FILE_MACHINE_ARM64 43620

Name "${APP_NAME} ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$PROFILE\.zenpie\bin"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
ShowInstDetails nevershow
ShowUnInstDetails nevershow

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!insertmacro GetSize
!insertmacro un.GetParameters
!insertmacro un.GetOptions

!define MUI_ABORTWARNING
!define MUI_ICON "${ICON_PATH}"
!define MUI_UNICON "${ICON_PATH}"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${GUI_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "$(LaunchAppText)"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"

VIProductVersion "${VI_VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductName" "${APP_NAME}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileDescription" "${APP_NAME} Setup"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "LegalCopyright" "MIT License - ${APP_PUBLISHER}"
VIAddVersionKey /LANG=${LANG_SIMPCHINESE} "ProductName" "${APP_NAME}"
VIAddVersionKey /LANG=${LANG_SIMPCHINESE} "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey /LANG=${LANG_SIMPCHINESE} "FileDescription" "${APP_NAME} 安装程序"
VIAddVersionKey /LANG=${LANG_SIMPCHINESE} "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_SIMPCHINESE} "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_SIMPCHINESE} "LegalCopyright" "MIT License - ${APP_PUBLISHER}"

LangString SecCoreName ${LANG_ENGLISH} "ZenPie GUI (required)"
LangString SecCoreName ${LANG_SIMPCHINESE} "ZenPie 桌面界面（必选）"
LangString SecCoreDesc ${LANG_ENGLISH} "Install ZenPie desktop GUI and system tray."
LangString SecCoreDesc ${LANG_SIMPCHINESE} "安装 ZenPie 桌面主界面与系统托盘。"

LangString SecGatewayName ${LANG_ENGLISH} "Local Gateway & CLI"
LangString SecGatewayName ${LANG_SIMPCHINESE} "本地网关与命令行（zenpie）"
LangString SecGatewayDesc ${LANG_ENGLISH} "Install local zenpie gateway daemon and CLI alongside the desktop GUI."
LangString SecGatewayDesc ${LANG_SIMPCHINESE} "安装本地 zenpie 网关服务与命令行工具。"

LangString SecDesktopName ${LANG_ENGLISH} "Desktop Shortcut"
LangString SecDesktopName ${LANG_SIMPCHINESE} "创建桌面快捷方式"
LangString SecDesktopDesc ${LANG_ENGLISH} "Create a ZenPie shortcut on the Desktop."
LangString SecDesktopDesc ${LANG_SIMPCHINESE} "在桌面创建 ZenPie 快捷方式。"

LangString SecPathName ${LANG_ENGLISH} "Add to User PATH"
LangString SecPathName ${LANG_SIMPCHINESE} "添加到用户 PATH（命令行可用）"
LangString SecPathDesc ${LANG_ENGLISH} "Add the installation folder to your user PATH so zenpie works in terminals."
LangString SecPathDesc ${LANG_SIMPCHINESE} "将安装目录加入用户 PATH，可在终端直接运行 zenpie 命令。"

LangString LaunchAppText ${LANG_ENGLISH} "Launch ZenPie"
LangString LaunchAppText ${LANG_SIMPCHINESE} "立即启动 ZenPie"

LangString UninstallShortcutName ${LANG_ENGLISH} "Uninstall ZenPie"
LangString UninstallShortcutName ${LANG_SIMPCHINESE} "卸载 ZenPie"

LangString ErrUnsupportedArchArm64 ${LANG_ENGLISH} "This installer is built for Windows ARM64 and cannot run on this architecture."
LangString ErrUnsupportedArchArm64 ${LANG_SIMPCHINESE} "此安装包仅适用于 Windows ARM64 设备，无法在当前系统架构上运行。"

LangString ErrUnsupportedArchX64 ${LANG_ENGLISH} "This installer requires 64-bit Windows."
LangString ErrUnsupportedArchX64 ${LANG_SIMPCHINESE} "此安装包需要 64 位 Windows 系统。"

LangString PromptRemoveData ${LANG_ENGLISH} "Also delete ZenPie user data (%USERPROFILE%\.zenpie, including configuration, plugins, skills, and keys)?"
LangString PromptRemoveData ${LANG_SIMPCHINESE} "是否同时删除 ZenPie 用户数据目录（%USERPROFILE%\.zenpie，包含配置、插件、技能与密钥）？"

!macro DefineStopZenPie un
Function ${un}StopRunningZenPie
  ${If} ${FileExists} "$INSTDIR\${GATEWAY_EXE}"
    nsExec::ExecToStack '"$INSTDIR\${GATEWAY_EXE}" stop --all'
    Pop $0
    Pop $1
    nsExec::ExecToStack '"$INSTDIR\${GATEWAY_EXE}" stop'
    Pop $0
    Pop $1
  ${EndIf}
  ${If} "$INSTDIR" != "${LEGACY_INSTALL_DIR}"
  ${AndIf} ${FileExists} "${LEGACY_INSTALL_DIR}\${GATEWAY_EXE}"
    nsExec::ExecToStack '"${LEGACY_INSTALL_DIR}\${GATEWAY_EXE}" stop --all'
    Pop $0
    Pop $1
  ${EndIf}
  nsExec::ExecToStack 'taskkill /F /IM ${GUI_EXE}'
  Pop $0
  Pop $1
  nsExec::ExecToStack 'taskkill /F /IM ${GATEWAY_EXE}'
  Pop $0
  Pop $1
  Sleep 300
FunctionEnd
!macroend
!insertmacro DefineStopZenPie ""
!insertmacro DefineStopZenPie "un."

Function AddInstallDirToUserPath
  System::Call 'kernel32::SetEnvironmentVariableW(w "ZENPIE_INSTDIR", w "$INSTDIR")'
  nsExec::ExecToStack `powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -Command "$$d=$$env:ZENPIE_INSTDIR.TrimEnd([char]92); $$p=[Environment]::GetEnvironmentVariable('Path','User'); $$a=@(); if($$p){$$a=@($$p.Split(';')|Where-Object{$$_.Trim() -ne ''})}; if(-not ($$a|Where-Object{$$_.Trim().Trim([char]34).TrimEnd([char]92) -ieq $$d})){$$a+=$$d; [Environment]::SetEnvironmentVariable('Path',($$a -join ';'),'User')}"`
  Pop $0
  Pop $1
FunctionEnd

!macro DefineRemoveDirFromUserPath un
Function ${un}RemoveDirFromUserPath
  Pop $R0
  System::Call 'kernel32::SetEnvironmentVariableW(w "ZENPIE_INSTDIR", w "$R0")'
  nsExec::ExecToStack `powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -Command "$$d=$$env:ZENPIE_INSTDIR.TrimEnd([char]92); $$p=[Environment]::GetEnvironmentVariable('Path','User'); if($$p){$$k=@($$p.Split(';')|Where-Object{$$t=$$_.Trim(); $$t -ne '' -and $$t.Trim([char]34).TrimEnd([char]92) -ine $$d}); [Environment]::SetEnvironmentVariable('Path',($$k -join ';'),'User')}"`
  Pop $0
  Pop $1
FunctionEnd
!macroend
!insertmacro DefineRemoveDirFromUserPath ""
!insertmacro DefineRemoveDirFromUserPath "un."

Function .onInit
  System::Call 'kernel32::IsWow64Process2(p -1, *i 0 .r0, *i 0 .r1)i.r2'
  ${If} $2 <> 0
    IntOp $1 $1 & 0xFFFF
    !if "${ARCH}" == "arm64"
      ${If} $1 <> ${IMAGE_FILE_MACHINE_ARM64}
        MessageBox MB_OK|MB_ICONSTOP "$(ErrUnsupportedArchArm64)"
        Abort
      ${EndIf}
    !else
      ${If} $1 <> ${IMAGE_FILE_MACHINE_AMD64}
      ${AndIf} $1 <> ${IMAGE_FILE_MACHINE_ARM64}
        MessageBox MB_OK|MB_ICONSTOP "$(ErrUnsupportedArchX64)"
        Abort
      ${EndIf}
    !endif
  ${EndIf}
  ${If} "$INSTDIR" == "${LEGACY_INSTALL_DIR}"
    StrCpy $INSTDIR "$PROFILE\.zenpie\bin"
  ${EndIf}
FunctionEnd

Section "$(SecCoreName)" SecCore
  SectionIn RO
  Call StopRunningZenPie
  SetOutPath "$INSTDIR"

  Delete "$INSTDIR\${GATEWAY_EXE}"
  Delete "$INSTDIR\${GATEWAY_EXE}.zenpie-*"

  ${If} "$INSTDIR" != "${LEGACY_INSTALL_DIR}"
  ${AndIf} ${FileExists} "${LEGACY_INSTALL_DIR}\${GATEWAY_EXE}"
    Delete "${LEGACY_INSTALL_DIR}\${GATEWAY_EXE}"
    Delete "${LEGACY_INSTALL_DIR}\${GATEWAY_EXE}.zenpie-*"
    Delete "${LEGACY_INSTALL_DIR}\LICENSE"
    Delete "${LEGACY_INSTALL_DIR}\Uninstall.exe"
    RMDir "${LEGACY_INSTALL_DIR}"
    Push "${LEGACY_INSTALL_DIR}"
    Call RemoveDirFromUserPath
  ${EndIf}

  ClearErrors
  ReadRegStr $0 HKCU "${RUN_KEY}" "com.zenappdev.zenpie.desktop"
  ${IfNot} ${Errors}
    ${If} $0 != ""
      WriteRegStr HKCU "${RUN_KEY}" "com.zenappdev.zenpie.gui" '"$INSTDIR\${GUI_EXE}" --tray'
    ${EndIf}
    DeleteRegValue HKCU "${RUN_KEY}" "com.zenappdev.zenpie.desktop"
  ${EndIf}

  File "/oname=${GUI_EXE}" "${GUI_BIN_PATH}"
  File "/oname=LICENSE" "${LICENSE_PATH}"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${GUI_EXE}" "" "$INSTDIR\${GUI_EXE}" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\$(UninstallShortcutName).lnk" "$INSTDIR\Uninstall.exe"

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "${APP_URL}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${GUI_EXE},0"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
SectionEnd

Section "$(SecGatewayName)" SecGateway
  SetOutPath "$INSTDIR"
  File "/oname=${GATEWAY_EXE}" "${GATEWAY_BIN_PATH}"
SectionEnd

Section "$(SecDesktopName)" SecDesktop
  SetOutPath "$INSTDIR"
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${GUI_EXE}" "" "$INSTDIR\${GUI_EXE}" 0
SectionEnd

Section "$(SecPathName)" SecPath
  Call AddInstallDirToUserPath
SectionEnd

Section "-Finalize"
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" "$0"
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecCore} "$(SecCoreDesc)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecGateway} "$(SecGatewayDesc)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "$(SecDesktopDesc)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecPath} "$(SecPathDesc)"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  Call un.StopRunningZenPie
  Push "$INSTDIR"
  Call un.RemoveDirFromUserPath

  DeleteRegValue HKCU "${RUN_KEY}" "com.zenappdev.zenpie.desktop"
  DeleteRegValue HKCU "${RUN_KEY}" "com.zenappdev.zenpie.gui"
  DeleteRegValue HKCU "${RUN_KEY}" "com.zenappdev.zenpie.gateway"

  Delete "$DESKTOP\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"

  Delete "$INSTDIR\${GUI_EXE}"
  Delete "$INSTDIR\${GUI_EXE}.zenpie-*"
  Delete "$INSTDIR\${GATEWAY_EXE}"
  Delete "$INSTDIR\${GATEWAY_EXE}.zenpie-*"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${UNINSTALL_KEY}"

  ${If} ${FileExists} "$PROFILE\.zenpie\*.*"
    ${un.GetParameters} $R0
    ClearErrors
    ${un.GetOptions} $R0 "/PURGEDATA" $R1
    ${IfNot} ${Errors}
      RMDir /r "$PROFILE\.zenpie"
    ${ElseIfNot} ${Silent}
      MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "$(PromptRemoveData)" IDYES remove_data IDNO keep_data
      remove_data:
        RMDir /r "$PROFILE\.zenpie"
      keep_data:
    ${EndIf}
  ${EndIf}
SectionEnd
