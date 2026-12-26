Unicode true
!ifndef PRODUCT_VERSION
  !define PRODUCT_VERSION "0.3.0"
!endif
!ifndef SOURCE_DIR
  !define SOURCE_DIR "${__FILEDIR__}\..\dist\windows-x64"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "${__FILEDIR__}\..\dist\MailThread-${PRODUCT_VERSION}-windows-x64-setup.exe"
!endif
!include "MUI2.nsh"
!include "LogicLib.nsh"

Name "对话式邮箱 MailThread"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\MailThread"
InstallDirRegKey HKCU "Software\MailThread" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ICON "${SOURCE_DIR}\icon.ico"
!define MUI_UNICON "${SOURCE_DIR}\icon.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\mail-desktop.exe"
!define MUI_FINISHPAGE_RUN_TEXT "运行 对话式邮箱"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

Function .onInit
  ClearErrors
  ReadRegStr $0 HKLM "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  ReadRegStr $1 HKCU "Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  ReadRegStr $2 HKLM "SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  ${If} $0 == ""
  ${AndIf} $1 == ""
  ${AndIf} $2 == ""
    MessageBox MB_OK|MB_ICONEXCLAMATION "未检测到 Microsoft Edge WebView2 Runtime。$\r$\n请先安装 WebView2 Runtime（Windows 11 通常已自带），再运行本安装程序。"
    Abort
  ${EndIf}
FunctionEnd

Section "安装 对话式邮箱" SEC_MAIN
  SetOutPath "$INSTDIR"
  File "${SOURCE_DIR}\mail-desktop.exe"
  File "${SOURCE_DIR}\WebView2Loader.dll"
  File "${SOURCE_DIR}\onnxruntime.dll"
  File "${SOURCE_DIR}\README.md"
  File "${SOURCE_DIR}\LICENSE"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateDirectory "$SMPROGRAMS\对话式邮箱"
  CreateShortCut "$SMPROGRAMS\对话式邮箱\对话式邮箱.lnk" "$INSTDIR\mail-desktop.exe" "" "$INSTDIR\mail-desktop.exe" 0
  CreateShortCut "$SMPROGRAMS\对话式邮箱\卸载.lnk" "$INSTDIR\uninstall.exe"
  CreateShortCut "$DESKTOP\对话式邮箱.lnk" "$INSTDIR\mail-desktop.exe" "" "$INSTDIR\mail-desktop.exe" 0

  WriteRegStr HKCU "Software\MailThread" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\MailThread" "DisplayName" "对话式邮箱 MailThread"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\MailThread" "DisplayVersion" "${PRODUCT_VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\MailThread" "Publisher" "MailThread contributors"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\MailThread" "DisplayIcon" "$INSTDIR\mail-desktop.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\MailThread" "UninstallString" "$INSTDIR\uninstall.exe"
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\MailThread" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\MailThread" "NoRepair" 1
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\mail-desktop.exe"
  Delete "$INSTDIR\WebView2Loader.dll"
  Delete "$INSTDIR\onnxruntime.dll"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\对话式邮箱\对话式邮箱.lnk"
  Delete "$SMPROGRAMS\对话式邮箱\卸载.lnk"
  RMDir "$SMPROGRAMS\对话式邮箱"
  Delete "$DESKTOP\对话式邮箱.lnk"
  DeleteRegKey HKCU "Software\MailThread"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\MailThread"
SectionEnd
