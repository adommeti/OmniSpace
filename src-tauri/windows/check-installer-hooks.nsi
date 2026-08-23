; Compiles `installer-hooks.nsh` on its own, so that a syntax error in it fails
; a pull request instead of a release.
;
; WHY THIS FILE EXISTS. `installer-hooks.nsh` is not a script -- it is a single
; `!macro` body that Tauri splices into its generated installer. Nothing in CI
; parsed it: the `Windows build` job runs `tauri build --no-bundle`, which never
; invokes NSIS, so the first thing to ever read the file was the bundler, twenty
; minutes into a tagged release. This stub is the smallest script that makes
; `makensis` compile that macro for real.
;
; RUN IT:
;
;   makensis -V2 -WX -DHOOKFILE=/abs/path/to/installer-hooks.nsh \
;     src-tauri/windows/check-installer-hooks.nsi
;
; Dash flags, not the Windows slash form. The POSIX build of makensis reads
; `/V2` as a script filename and fails with `Can't open script "/V2"`.
;
; WHAT IT CATCHES: unbalanced `${If}`/`${EndIf}`, misspelled LogicLib and
; FileFunc macros, jumps to labels that do not exist, misspelled `$Variable` and
; `${DEFINE}` names, wrong argument counts, unterminated strings and macros, and
; a broken `\` line continuation -- each verified against a deliberately
; corrupted copy of the hook.
;
; WHAT IT DOES NOT CATCH, and this list is the point: unbalanced `Push`/`Pop`
; (NSIS has no compile-time stack model -- deleting a `Pop` compiles clean), a
; registry path written with the wrong separators, any logic error at all, and
; every runtime behaviour. It also cannot notice if Tauri renames the variables
; below, because this file declares them itself. It is a syntax and
; symbol-resolution gate. It is not a substitute for building an installer.

Unicode true

; ---------------------------------------------------------------------------
; Ordering below deliberately mirrors Tauri's own `installer.nsi`, which
; `!include`s the hook file at its line 35 -- BEFORE `!define BUNDLEID` (line
; 54) and before `Var UpdateMode` (74) and `Var DeleteAppDataCheckboxState`
; (426). That only works because the hook body lives inside `!macro`/`!macroend`
; and is stored verbatim until `!insertmacro`. Defining the symbols first would
; still compile, but it would be validating an arrangement that never ships.
; ---------------------------------------------------------------------------

; The real template reaches LogicLib transitively through MUI2.nsh. Pulling it
; in directly keeps this stub from dragging in MUI2's installer pages, which
; have nothing to do with checking a macro.
!include "LogicLib.nsh"    ; ${If} / ${AndIf} / ${EndIf}
!include "FileFunc.nsh"    ; ${GetFileAttributes}

!ifndef HOOKFILE
  !define HOOKFILE "installer-hooks.nsh"
!endif
!include "${HOOKFILE}"

; Substituted from `tauri.conf.json` in a real build; any string will do here.
!define BUNDLEID "com.omnispace.ai"

; Declared by Tauri's template and populated in the uninstaller before the hook
; runs -- `$UpdateMode` in `un.onInit` from the `/UPDATE` flag, and
; `$DeleteAppDataCheckboxState` from the confirm page's checkbox.
Var UpdateMode
Var DeleteAppDataCheckboxState

Name "OmniSpace installer-hooks syntax check"
!ifndef OUTFILE
  !define OUTFILE "hookcheck.exe"
!endif
OutFile "${OUTFILE}"
InstallDir "$PROGRAMFILES64\HookCheck"
RequestExecutionLevel admin

; `WriteUninstaller` is load-bearing, not boilerplate. Without it makensis
; raises `warning 6020` and DISCARDS the whole uninstaller section, so the macro
; body is never compiled and the check goes green whatever the hook contains.
; `-WX` is what stops that being silent: measured on 3.12, dropping this line
; exits 1 with 6020 under `-WX` and exits 0 without it. That is the reason the
; CI step treats warnings as errors -- not strictness for its own sake, but so
; this harness cannot be gutted without failing.
Section "Install"
  WriteUninstaller "$INSTDIR\uninstall.exe"
SectionEnd

Section "Uninstall"
  ; Both assignments are required, not scaffolding. A `Var` that is declared and
  ; never written is `warning 6001` ("not referenced or never set, wasting
  ; memory"), which is fatal under `-WX`. The real uninstaller sets both before
  ; reaching the hook, so writing them here matches it; the values are
  ; irrelevant, since nothing runs.
  StrCpy $UpdateMode 0
  StrCpy $DeleteAppDataCheckboxState 1

  ; Tauri inserts the hook as the first statement of `Section Uninstall`, under
  ; an `!ifmacrodef` guard. Same position here.
  !insertmacro NSIS_HOOK_PREUNINSTALL
SectionEnd
