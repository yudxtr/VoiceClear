; Keeps "Start with my last settings" when the setup runs over an installed copy. The setup first
; runs the old uninstaller, which takes the app off the list of programs that start with Windows.

Var StartEntry

!define MUI_CUSTOMFUNCTION_GUIINIT RememberStart

; Used only for its place: the product's name is not known yet where this file is read.
!macro NSIS_HOOK_PREFINISHPAGE
  Function RememberStart
    ReadRegStr $StartEntry HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}"
  FunctionEnd
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ${If} $StartEntry != ""
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}" '"$INSTDIR\${MAINBINARYNAME}.exe" --tray'
  ${EndIf}
!macroend
