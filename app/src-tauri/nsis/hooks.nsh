; Tinsley-VM NSIS installer hooks
; 1) Native interactive Prerequisite Check wizard page (x64, OS build, disk space, WebView2, WHPX, optional tools)
; 2) Hard pre-install guard (also enforced in /S silent and /P passive installs)
; 3) In-place upgrade migration from legacy NtscVM-Cage (never touches %USERPROFILE%\.ntscvm-cage)

!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"
!include "nsDialogs.nsh"
!include "WinMessages.nsh"

Var TinsleyPrereqDialog
Var TinsleyPrereqStatusLbl
Var TinsleyPrereqReportBox
Var TinsleyPrereqRecheckBtn
Var TinsleyPrereqFailCount
Var TinsleyPrereqWarnCount
Var TinsleyPrereqReport
Var TinsleyPrereqSummary
Var TinsleyIsZh
Var TinsleyPrereqCRLF

Page custom TinsleyPrereqPageCreate TinsleyPrereqPageLeave

Function TinsleyRunPrereqChecks
  StrCpy $TinsleyPrereqCRLF "$\r$\n"
  StrCpy $TinsleyPrereqFailCount 0
  StrCpy $TinsleyPrereqWarnCount 0
  StrCpy $TinsleyPrereqReport ""

  ${If} $LANGUAGE == 2052
    StrCpy $TinsleyIsZh 1
  ${Else}
    StrCpy $TinsleyIsZh 0
  ${EndIf}

  ; -------------------------------------------------------------------------
  ; 1. CPU Architecture (x64) [Blocking]
  ; -------------------------------------------------------------------------
  ${If} ${RunningX64}
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] CPU 架构: x64 (64-bit)$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] CPU Architecture: x64 (64-bit)$TinsleyPrereqCRLF"
    ${EndIf}
  ${Else}
    IntOp $TinsleyPrereqFailCount $TinsleyPrereqFailCount + 1
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[FAIL] CPU 架构: 非 x64，Tinsley-VM 需要 64 位 Windows$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[FAIL] CPU Architecture: Non-x64 host (64-bit Windows required)$TinsleyPrereqCRLF"
    ${EndIf}
  ${EndIf}

  ; -------------------------------------------------------------------------
  ; 2. Windows Build Number (>= 19045 / Win10 22H2+) [Blocking]
  ; -------------------------------------------------------------------------
  SetRegView 64
  ReadRegStr $R0 HKLM "SOFTWARE\Microsoft\Windows NT\CurrentVersion" "CurrentBuildNumber"
  ${If} $R0 == ""
    StrCpy $R0 "0"
  ${EndIf}
  IntOp $R1 $R0 + 0
  ${If} $R1 >= 22000
    StrCpy $R2 "Windows 11"
  ${Else}
    StrCpy $R2 "Windows 10"
  ${EndIf}
  ${If} $R1 >= 19045
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] 系统版本: $R2 (Build $R1)$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] OS Version: $R2 (Build $R1)$TinsleyPrereqCRLF"
    ${EndIf}
  ${Else}
    IntOp $TinsleyPrereqFailCount $TinsleyPrereqFailCount + 1
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[FAIL] 系统版本: $R2 (Build $R1)，最低要求 Windows 10 22H2 (Build 19045)$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[FAIL] OS Version: $R2 (Build $R1), requires Build 19045+ (Win10 22H2+)$TinsleyPrereqCRLF"
    ${EndIf}
  ${EndIf}

  ; -------------------------------------------------------------------------
  ; 3. Available Disk Space (>= 4 GiB min, >= 8 GiB recommended) [Blocking < 4 GiB]
  ; -------------------------------------------------------------------------
  StrCpy $R0 "$INSTDIR"
  ${If} $R0 == ""
    StrCpy $R0 "$LOCALAPPDATA"
  ${Else}
    StrCpy $R3 $R0 11
    ${If} $R3 == "placeholder"
      StrCpy $R0 "$LOCALAPPDATA"
    ${EndIf}
  ${EndIf}
  ${GetRoot} "$R0" $R1
  ${If} $R1 == ""
    ${GetRoot} "$LOCALAPPDATA" $R1
  ${EndIf}
  ${GetRoot} "$WINDIR" $R4
  ${DriveSpace} "$R1\" "/D=F /S=M" $R2
  IntOp $R3 $R2 / 1024
  ${If} $R2 < 4096
    IntOp $TinsleyPrereqFailCount $TinsleyPrereqFailCount + 1
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[FAIL] 磁盘空间 ($R1): 约 $R3 GiB 可用，最低需要 4 GiB$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[FAIL] Disk Space ($R1): ~$R3 GiB free, minimum 4 GiB required$TinsleyPrereqCRLF"
    ${EndIf}
  ${ElseIf} $R2 < 8192
    IntOp $TinsleyPrereqWarnCount $TinsleyPrereqWarnCount + 1
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[WARN] 磁盘空间 ($R1): 约 $R3 GiB 可用（建议预留 8 GiB 以上）$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[WARN] Disk Space ($R1): ~$R3 GiB free (8 GiB+ recommended)$TinsleyPrereqCRLF"
    ${EndIf}
  ${Else}
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] 磁盘空间 ($R1): 约 $R3 GiB 可用$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] Disk Space ($R1): ~$R3 GiB free$TinsleyPrereqCRLF"
    ${EndIf}
  ${EndIf}
  ${If} $R1 != $R4
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[INFO] 安装位置: 非系统盘 ($R1)，建议程序装在 $R4（镜像可迁移）$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[INFO] Install Drive: Non-system ($R1); $R4 recommended (VM disks can migrate)$TinsleyPrereqCRLF"
    ${EndIf}
  ${EndIf}

  ; -------------------------------------------------------------------------
  ; 4. Microsoft Edge WebView2 Evergreen Runtime [Advisory / Auto-installed]
  ; -------------------------------------------------------------------------
  StrCpy $R0 ""
  ReadRegStr $R0 HKLM "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  ${If} $R0 == ""
  ${OrIf} $R0 == "0.0.0.0"
    ReadRegStr $R0 HKLM "SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  ${EndIf}
  ${If} $R0 == ""
  ${OrIf} $R0 == "0.0.0.0"
    ReadRegStr $R0 HKCU "Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  ${EndIf}
  ${If} $R0 != ""
  ${AndIf} $R0 != "0.0.0.0"
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] WebView2 运行时: v$R0$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] WebView2 Runtime: v$R0$TinsleyPrereqCRLF"
    ${EndIf}
  ${Else}
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[INFO] WebView2 运行时: 未检测到（安装过程中将自动下载引导器）$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[INFO] WebView2 Runtime: Not found (bootstrapper will download automatically)$TinsleyPrereqCRLF"
    ${EndIf}
  ${EndIf}

  ; -------------------------------------------------------------------------
  ; 5. Windows Hypervisor Platform (WHPX) [Advisory Warning]
  ; -------------------------------------------------------------------------
  System::Call 'WinHvPlatform::WHvGetCapability(i 0, *l .r0, i 8, *i .r1) i .r2'
  ${If} $2 == "0"
    IntOp $3 $0 & 1
    ${If} $3 == 1
      ${If} $TinsleyIsZh == 1
        StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] WHPX 硬件加速: 已就绪$TinsleyPrereqCRLF"
      ${Else}
        StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] WHPX Acceleration: Ready$TinsleyPrereqCRLF"
      ${EndIf}
    ${Else}
      IntOp $TinsleyPrereqWarnCount $TinsleyPrereqWarnCount + 1
      ${If} $TinsleyIsZh == 1
        StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[WARN] WHPX 硬件加速: 未启用（安装后可在向导一键开启，或运行 dism /online /enable-feature /featurename:HypervisorPlatform /all）$TinsleyPrereqCRLF"
      ${Else}
        StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[WARN] WHPX Acceleration: Not enabled (enable in Wizard or run dism /online /enable-feature /featurename:HypervisorPlatform /all)$TinsleyPrereqCRLF"
      ${EndIf}
    ${EndIf}
  ${Else}
    ${DisableX64FSRedirection}
    ${If} ${FileExists} "$SYSDIR\WinHvPlatform.dll"
      ${If} $TinsleyIsZh == 1
        StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[INFO] WHPX 硬件加速: 检测到 WinHvPlatform.dll（启动后执行完整探测）$TinsleyPrereqCRLF"
      ${Else}
        StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[INFO] WHPX Acceleration: WinHvPlatform.dll found (verified on first launch)$TinsleyPrereqCRLF"
      ${EndIf}
    ${Else}
      IntOp $TinsleyPrereqWarnCount $TinsleyPrereqWarnCount + 1
      ${If} $TinsleyIsZh == 1
        StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[WARN] WHPX 硬件加速: 未启用（将自动降级 TCG，建议开启 HypervisorPlatform）$TinsleyPrereqCRLF"
      ${Else}
        StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[WARN] WHPX Acceleration: Not enabled (will fall back to TCG; HypervisorPlatform recommended)$TinsleyPrereqCRLF"
      ${EndIf}
    ${EndIf}
    ${EnableX64FSRedirection}
  ${EndIf}

  ; -------------------------------------------------------------------------
  ; 6. Optional Host Tools (ssh.exe & wt.exe) & Legacy NtscVM-Cage Check
  ; -------------------------------------------------------------------------
  ${DisableX64FSRedirection}
  ${If} ${FileExists} "$SYSDIR\OpenSSH\ssh.exe"
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] OpenSSH 客户端 (可选): 已安装$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] OpenSSH Client (Optional): Installed$TinsleyPrereqCRLF"
    ${EndIf}
  ${Else}
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[INFO] OpenSSH 客户端 (可选): 未安装（内置 Web 终端不受影响）$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[INFO] OpenSSH Client (Optional): Not found (built-in Web Terminal works)$TinsleyPrereqCRLF"
    ${EndIf}
  ${EndIf}
  ${EnableX64FSRedirection}

  ${If} ${FileExists} "$LOCALAPPDATA\Microsoft\WindowsApps\wt.exe"
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] Windows Terminal (可选): 已安装$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[PASS] Windows Terminal (Optional): Installed$TinsleyPrereqCRLF"
    ${EndIf}
  ${Else}
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[INFO] Windows Terminal (可选): 未安装（内置 Web 终端不受影响）$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[INFO] Windows Terminal (Optional): Not found (built-in Web Terminal works)$TinsleyPrereqCRLF"
    ${EndIf}
  ${EndIf}

  ReadRegStr $R0 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\NtscVM-Cage" "UninstallString"
  ${If} $R0 != ""
  ${OrIf} ${FileExists} "$LOCALAPPDATA\NtscVM-Cage\uninstall.exe"
  ${OrIf} ${FileExists} "$LOCALAPPDATA\Programs\NtscVM-Cage\uninstall.exe"
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[INFO] 迁移检测: 发现旧版 NtscVM-Cage，将自动清理安装项并保留 .ntscvm-cage 虚拟机数据$TinsleyPrereqCRLF"
    ${Else}
      StrCpy $TinsleyPrereqReport "$TinsleyPrereqReport[INFO] Migration: Legacy NtscVM-Cage detected (will clean up while keeping .ntscvm-cage VM data)$TinsleyPrereqCRLF"
    ${EndIf}
  ${EndIf}

  SetRegView lastused

  ${If} $TinsleyPrereqFailCount > 0
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqSummary "前置依赖未满足（$TinsleyPrereqFailCount 项阻断，$TinsleyPrereqWarnCount 项警告），请修复后点击「重新检测」。"
    ${Else}
      StrCpy $TinsleyPrereqSummary "Prerequisites failed ($TinsleyPrereqFailCount blocking, $TinsleyPrereqWarnCount warning). Fix and click Re-check."
    ${EndIf}
  ${ElseIf} $TinsleyPrereqWarnCount > 0
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqSummary "必要前置依赖已满足（$TinsleyPrereqWarnCount 项建议警告），可继续安装。"
    ${Else}
      StrCpy $TinsleyPrereqSummary "Required prerequisites passed ($TinsleyPrereqWarnCount advisory warning). Ready to install."
    ${EndIf}
  ${Else}
    ${If} $TinsleyIsZh == 1
      StrCpy $TinsleyPrereqSummary "所有前置依赖检测通过，可继续安装 Tinsley-VM。"
    ${Else}
      StrCpy $TinsleyPrereqSummary "All prerequisite checks passed. Ready to install Tinsley-VM."
    ${EndIf}
  ${EndIf}
FunctionEnd

Function TinsleyPrereqRefreshUI
  Call TinsleyRunPrereqChecks
  ${NSD_SetText} $TinsleyPrereqStatusLbl "$TinsleyPrereqSummary"
  ${NSD_SetText} $TinsleyPrereqReportBox "$TinsleyPrereqReport"
  GetDlgItem $R0 $HWNDPARENT 1
  ${If} $TinsleyPrereqFailCount > 0
    EnableWindow $R0 0
  ${Else}
    EnableWindow $R0 1
  ${EndIf}
FunctionEnd

Function TinsleyPrereqPageCreate
  ${If} ${Silent}
    Abort
  ${EndIf}
  ClearErrors
  ${GetOptions} $CMDLINE "/P" $R0
  ${IfNot} ${Errors}
    Abort
  ${EndIf}
  ClearErrors
  ${GetOptions} $CMDLINE "/UPDATE" $R0
  ${IfNot} ${Errors}
    Abort
  ${EndIf}

  ${If} $LANGUAGE == 2052
    !insertmacro MUI_HEADER_TEXT "前置依赖检测" "安装前检查系统架构、版本、磁盘空间与虚拟化运行环境。"
  ${Else}
    !insertmacro MUI_HEADER_TEXT "Prerequisite Check" "Checking OS version, architecture, disk space, and runtime dependencies."
  ${EndIf}

  nsDialogs::Create 1018
  Pop $TinsleyPrereqDialog
  ${If} $TinsleyPrereqDialog == error
    Abort
  ${EndIf}

  ${NSD_CreateLabel} 0 0 100% 16u ""
  Pop $TinsleyPrereqStatusLbl

  nsDialogs::CreateControl EDIT \
    ${DEFAULT_STYLES}|${WS_VSCROLL}|${WS_TABSTOP}|${ES_MULTILINE}|${ES_READONLY}|${ES_WANTRETURN} \
    ${WS_EX_WINDOWEDGE}|${WS_EX_CLIENTEDGE} \
    0 20u 100% 96u ""
  Pop $TinsleyPrereqReportBox

  ${If} $LANGUAGE == 2052
    ${NSD_CreateButton} 220u 122u 78u 15u "重新检测"
  ${Else}
    ${NSD_CreateButton} 220u 122u 78u 15u "Re-check"
  ${EndIf}
  Pop $TinsleyPrereqRecheckBtn
  ${NSD_OnClick} $TinsleyPrereqRecheckBtn TinsleyPrereqRefreshUI

  Call TinsleyPrereqRefreshUI
  nsDialogs::Show
FunctionEnd

Function TinsleyPrereqPageLeave
  ${If} $TinsleyPrereqFailCount > 0
    ${If} $LANGUAGE == 2052
      MessageBox MB_ICONSTOP|MB_OK "存在未满足的必要前置依赖：$TinsleyPrereqCRLF$TinsleyPrereqCRLF$TinsleyPrereqReport"
    ${Else}
      MessageBox MB_ICONSTOP|MB_OK "Required prerequisites are not met:$TinsleyPrereqCRLF$TinsleyPrereqCRLF$TinsleyPrereqReport"
    ${EndIf}
    Abort
  ${EndIf}
FunctionEnd

!macro NSIS_HOOK_PREINSTALL
  ; 0. Hard-enforce prerequisite checks (also covers /S silent & /P passive installs)
  Call TinsleyRunPrereqChecks
  DetailPrint "$TinsleyPrereqSummary"
  ${If} $TinsleyPrereqFailCount > 0
    ${IfNot} ${Silent}
      MessageBox MB_ICONSTOP|MB_OK "$TinsleyPrereqSummary$TinsleyPrereqCRLF$TinsleyPrereqCRLF$TinsleyPrereqReport"
    ${EndIf}
    SetErrorLevel 1
    Abort
  ${EndIf}

  ; 1. Detect legacy NtscVM-Cage uninstall entry (HKCU currentUser mode)
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\NtscVM-Cage" "UninstallString"
  ${If} $0 != ""
    ; Strip optional surrounding quotes around UninstallString
    StrCpy $1 $0 1
    ${If} $1 == '"'
      StrCpy $0 $0 "" 1
      StrCpy $0 $0 -1
    ${EndIf}
    ${If} ${FileExists} "$0"
      ${GetParent} "$0" $2
      ExecWait '"$0" /S _?=$2'
      Delete "$0"
      RMDir "$2"
    ${EndIf}
  ${EndIf}

  ; 2. Fallback: check default legacy install folders directly
  ${If} ${FileExists} "$LOCALAPPDATA\NtscVM-Cage\uninstall.exe"
    ExecWait '"$LOCALAPPDATA\NtscVM-Cage\uninstall.exe" /S _?=$LOCALAPPDATA\NtscVM-Cage'
  ${EndIf}
  ${If} ${FileExists} "$LOCALAPPDATA\Programs\NtscVM-Cage\uninstall.exe"
    ExecWait '"$LOCALAPPDATA\Programs\NtscVM-Cage\uninstall.exe" /S _?=$LOCALAPPDATA\Programs\NtscVM-Cage'
  ${EndIf}

  ; 3. Remove legacy exe/shortcuts/registry keys and empty install folders (do NOT touch .ntscvm-cage)
  Delete "$LOCALAPPDATA\NtscVM-Cage\uninstall.exe"
  Delete "$LOCALAPPDATA\NtscVM-Cage\ntscvm-cage-tauri.exe"
  Delete "$LOCALAPPDATA\NtscVM-Cage\ntscvm.exe"
  Delete "$LOCALAPPDATA\NtscVM-Cage\NtscVM-Cage.exe"
  RMDir "$LOCALAPPDATA\NtscVM-Cage"
  Delete "$LOCALAPPDATA\Programs\NtscVM-Cage\uninstall.exe"
  Delete "$LOCALAPPDATA\Programs\NtscVM-Cage\ntscvm-cage-tauri.exe"
  Delete "$LOCALAPPDATA\Programs\NtscVM-Cage\ntscvm.exe"
  Delete "$LOCALAPPDATA\Programs\NtscVM-Cage\NtscVM-Cage.exe"
  RMDir "$LOCALAPPDATA\Programs\NtscVM-Cage"
  Delete "$SMPROGRAMS\NtscVM-Cage.lnk"
  Delete "$SMPROGRAMS\NtscVM-Cage\NtscVM-Cage.lnk"
  RMDir "$SMPROGRAMS\NtscVM-Cage"
  Delete "$DESKTOP\NtscVM-Cage.lnk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\NtscVM-Cage"
  DeleteRegKey HKCU "Software\ntscvm\NtscVM-Cage"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "NtscVM-Cage"
!macroend
