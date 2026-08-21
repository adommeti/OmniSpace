; NSIS hooks for the OmniSpace AI installer.
;
; Tauri injects these macros into its generated installer script. Only the
; uninstall side is used: the installer itself has nothing to do that Tauri
; does not already do.
;
; The problem this solves. Uninstalling removes the program but leaves
; %LOCALAPPDATA%\dev.omnispace.app behind, and that directory holds one SQLite
; database per scan -- routinely gigabytes, occasionally tens of them. Leaving
; it is the right default, because reinstalling over a previous version must
; never destroy scan history. But a machine being decommissioned should not
; need a hand-written PowerShell command to become clean, which is what the
; documentation previously had to tell people.
;
; Why this iterates over profiles. The install is perMachine, so the
; uninstaller runs elevated and $LOCALAPPDATA resolves to whichever
; administrator approved the UAC prompt -- not to the person who ran the
; application. Deleting only $LOCALAPPDATA would silently remove nothing on
; exactly the machines where this matters most. The profile root comes from
; ProfileList rather than being assumed to be C:\Users, which is wrong on
; plenty of managed images.
;
; What it deliberately does not do. The API key lives in each user's Windows
; Credential Manager, which is per-user and encrypted with that user's key
; material; an elevated uninstaller cannot reach another account's vault. That
; omission is stated in the confirmation text rather than papered over.

!macro NSIS_HOOK_PREUNINSTALL
  ; Silent uninstalls (`/S`), including the one an updater performs before
  ; installing a new version, must never prompt and must never delete data.
  ${If} ${Silent}
    Goto omnispace_keep_data
  ${EndIf}

  MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 \
    "Also delete OmniSpace AI's scan data?$\r$\n$\r$\n\
     This removes every saved scan index, duplicate analysis and imported \
     snapshot for all users on this machine. It can be many gigabytes and it \
     cannot be undone.$\r$\n$\r$\n\
     Stored API keys are held per user in Windows Credential Manager and are \
     not removed by this step.$\r$\n$\r$\n\
     Choose No to keep your data. Reinstalling will find it again." \
    /SD IDNO IDYES omnispace_delete_data

  Goto omnispace_keep_data

  omnispace_delete_data:
    ; Profile root, e.g. C:\Users. Falls back to the uninstalling account only.
    ReadRegStr $0 HKLM \
      "SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList" \
      "ProfilesDirectory"
    ExpandEnvStrings $0 $0

    ${If} $0 == ""
      RMDir /r "$LOCALAPPDATA\dev.omnispace.app"
      Goto omnispace_keep_data
    ${EndIf}

    FindFirst $1 $2 "$0\*"
    omnispace_profile_loop:
      StrCmp $2 "" omnispace_profile_done
      StrCmp $2 "." omnispace_profile_next
      StrCmp $2 ".." omnispace_profile_next
      ; Guarded by IfFileExists so a profile without our directory, or a stray
      ; file where a directory was expected, is skipped rather than acted on.
      IfFileExists "$0\$2\AppData\Local\dev.omnispace.app\*.*" 0 omnispace_profile_next
        RMDir /r "$0\$2\AppData\Local\dev.omnispace.app"
      omnispace_profile_next:
        FindNext $1 $2
        Goto omnispace_profile_loop
    omnispace_profile_done:
      FindClose $1

  omnispace_keep_data:
!macroend
