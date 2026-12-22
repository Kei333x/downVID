; The default uninstaller removes only the folders named after the bundle identifier, but downVID keeps
; its data in folders named "downVID". With "Delete the application data" ticked, remove those too.
; $LOCALAPPDATA\downVID is also the installation folder: only the data folders inside it are listed.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    SetShellVarContext current
    RMDir /r "$APPDATA\downVID"
    RMDir /r "$LOCALAPPDATA\downVID\bin"
    RMDir /r "$LOCALAPPDATA\downVID\logs"
    RMDir /r "$LOCALAPPDATA\downVID\temp"
    RMDir /r "$LOCALAPPDATA\downVID\webview-auth"
    RMDir /r "$LOCALAPPDATA\downVID\webview-capture"
    ; The browser processes of the app's windows can hold their profile for a moment after it closes.
    ${If} ${FileExists} "$LOCALAPPDATA\downVID\webview-auth\*.*"
    ${OrIf} ${FileExists} "$LOCALAPPDATA\downVID\webview-capture\*.*"
      Sleep 2000
      RMDir /r "$LOCALAPPDATA\downVID\webview-auth"
      RMDir /r "$LOCALAPPDATA\downVID\webview-capture"
    ${EndIf}
    RMDir "$LOCALAPPDATA\downVID"
  ${EndIf}
!macroend
