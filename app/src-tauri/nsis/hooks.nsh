; Tinsley-VM NSIS installer hooks (in-place upgrade migration from legacy NtscVM-Cage)
; Never touches %USERPROFILE%\.ntscvm-cage so existing VM disks, config, and secrets are preserved.

!include "LogicLib.nsh"
!include "FileFunc.nsh"

!macro NSIS_HOOK_PREINSTALL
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
    ${EndIf}
  ${EndIf}

  ; 2. Fallback: check default legacy install folder directly
  ${If} ${FileExists} "$LOCALAPPDATA\Programs\NtscVM-Cage\uninstall.exe"
    ExecWait '"$LOCALAPPDATA\Programs\NtscVM-Cage\uninstall.exe" /S _?=$LOCALAPPDATA\Programs\NtscVM-Cage'
  ${EndIf}

  ; 3. Remove legacy exe/shortcuts/uninstall key and empty install folder (do NOT touch .ntscvm-cage)
  Delete "$LOCALAPPDATA\Programs\NtscVM-Cage\uninstall.exe"
  Delete "$LOCALAPPDATA\Programs\NtscVM-Cage\NtscVM-Cage.exe"
  RMDir "$LOCALAPPDATA\Programs\NtscVM-Cage"
  Delete "$SMPROGRAMS\NtscVM-Cage.lnk"
  Delete "$SMPROGRAMS\NtscVM-Cage\NtscVM-Cage.lnk"
  RMDir "$SMPROGRAMS\NtscVM-Cage"
  Delete "$DESKTOP\NtscVM-Cage.lnk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\NtscVM-Cage"
!macroend
