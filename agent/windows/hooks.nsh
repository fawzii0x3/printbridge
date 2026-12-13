; The agent registers itself to start at login when it runs. Remove that entry
; with the program, so nothing is left pointing at a deleted file.
!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "PrintBridge"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "PrintBridge"
!macroend
