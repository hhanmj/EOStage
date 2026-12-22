; Tauri v2 Windows NSIS installer hooks for EOStage.
;
; Upgrade design notes:
; 1. `bundle.windows.nsis.installMode` is pinned to `currentUser` (`HKCU`) and
;    `bundle.publisher` is intentionally omitted so `MANUFACTURER` remains the
;    stable identifier segment (`eostage` from `org.eostage.desktop`) used since
;    v0.1.2. Changing `MANUFACTURER` without registry migration would leave
;    `MANUPRODUCTKEY` empty during `PageLeaveReinstall`, producing an empty
;    `_?=` argument to `uninstall.exe` that aborts upgrade continuation.
; 2. In-app updates launch `EOStage_<version>_x64-setup.exe` with `/P /UPDATE /R`
;    so Tauri's NSIS template skips the interactive uninstall wizard, performs an
;    in-place passive upgrade, and automatically relaunches the updated binary.
; 3. When launched right before the previous app instance exits (for example the
;    600 ms graceful shutdown delay after clicking Update), wait briefly for the
;    old process to release its executable handle before `CheckIfAppIsRunning`
;    prompts or force-terminates it.

!macro NSIS_HOOK_PREINSTALL
  StrCpy $R8 0
  eostage_wait_graceful_exit:
    !if "${INSTALLMODE}" == "currentUser"
      nsis_tauri_utils::FindProcessCurrentUser "${MAINBINARYNAME}.exe"
    !else
      nsis_tauri_utils::FindProcess "${MAINBINARYNAME}.exe"
    !endif
    Pop $R9
    ${If} $R9 = 0
    ${AndIf} $R8 < 12
      IntOp $R8 $R8 + 1
      Sleep 250
      Goto eostage_wait_graceful_exit
    ${EndIf}
!macroend
