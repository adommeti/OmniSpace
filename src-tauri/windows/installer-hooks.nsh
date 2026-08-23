; NSIS hooks for the OmniSpace AI installer.
;
; Tauri injects these macros into its generated installer script. Only the
; uninstall side is used.
;
; WHAT THIS DOES NOT DO: it does not ask the user anything. Tauri's own
; uninstall confirmation page already carries a "Delete application data"
; checkbox, and the generated `Section Uninstall` acts on it -- removing
; `$APPDATA\${BUNDLEID}` and `$LOCALAPPDATA\${BUNDLEID}` when it is ticked and
; the run is not an update. A second prompt here would be a duplicate control
; whose answer could contradict the checkbox, and in a passive install
; (`setup.exe /P`, which is not silent) a modal message box would block forever
; with nobody present to dismiss it.
;
; WHAT IT ADDS: Tauri deletes only the *current* user's application data, and
; the install is perMachine, so the uninstaller runs elevated and
; `SetShellVarContext current` resolves to whichever administrator approved the
; UAC prompt -- not to the people who actually ran the application. On a shared
; or managed machine that removes nothing worth removing. This extends the same
; deletion across every profile on the box.
;
; WHY THE GATE IS `$DeleteAppDataCheckboxState` AND `$UpdateMode`, NOT
; `${Silent}`: Tauri never passes `/S` to the old uninstaller. When a newer
; installer removes a previous version it appends `/UPDATE` (and `/P` in
; passive mode) and nothing else, so a `${Silent}` guard would be false during
; an interactive upgrade and this hook would wipe scan history in the middle of
; what the user believes is an update. Both variables are parsed in the
; uninstaller before this macro is inserted.
;
; WHAT IT LEAVES ALONE: the API key. It lives in each user's Windows Credential
; Manager, encrypted with that user's key material, and an elevated uninstaller
; cannot reach another account's vault.

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    Push $0
    Push $1
    Push $2
    Push $3
    Push $4

    ; Enumerate ProfileList's per-SID subkeys and read each ProfileImagePath,
    ; rather than listing the children of ProfilesDirectory. ProfilesDirectory
    ; is only the default location for *new* profiles; a profile created before
    ; it changed, or placed explicitly elsewhere, lives outside it -- which is
    ; exactly the managed-image case this loop exists for. It also avoids
    ; walking Public, Default and desktop.ini.
    StrCpy $1 0
    omnispace_profile_enum:
      EnumRegKey $2 HKLM \
        "SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList" $1
      StrCmp $2 "" omnispace_profile_done
      IntOp $1 $1 + 1
      ReadRegStr $0 HKLM \
        "SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\$2" \
        "ProfileImagePath"
      StrCmp $0 "" omnispace_profile_enum
      ; REG_EXPAND_SZ, e.g. %SystemDrive%\Users\alice. ReadRegStr does not
      ; expand it, and a failed expansion yields an empty string.
      ExpandEnvStrings $0 $0
      StrCmp $0 "" omnispace_profile_enum

    ; No label here on purpose. Control only ever reaches the Local branch by
    ; falling through from the line above, and a label nothing jumps to is
    ; `warning 6012` -- which `check-installer-hooks.nsi` compiles with
    ; warnings fatal, so a decorative label would fail CI.
      StrCpy $3 "$0\AppData\Local\${BUNDLEID}"
      IfFileExists "$3\*.*" 0 omnispace_roaming
      ; RMDir /r is plain recursion with no reparse-point check, so it would
      ; delete *through* a junction. Relocating this directory to another
      ; volume with mklink /J is a realistic thing to do to a folder that holds
      ; tens of gigabytes of SQLite, and following it would destroy data the
      ; user never asked us to touch.
      ${GetFileAttributes} "$3" "REPARSE_POINT" $4
      StrCmp $4 1 omnispace_roaming
      DetailPrint "Removing $3"
      RMDir /r "$3"

    omnispace_roaming:
      StrCpy $3 "$0\AppData\Roaming\${BUNDLEID}"
      IfFileExists "$3\*.*" 0 omnispace_profile_enum
      ${GetFileAttributes} "$3" "REPARSE_POINT" $4
      StrCmp $4 1 omnispace_profile_enum
      DetailPrint "Removing $3"
      RMDir /r "$3"
      Goto omnispace_profile_enum

    omnispace_profile_done:
    Pop $4
    Pop $3
    Pop $2
    Pop $1
    Pop $0
  ${EndIf}
!macroend
