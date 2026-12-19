; Totum: gli hook del modello NSIS di Tauri (DA7f), letti dall'overlay di
; pacchetto (`bundle.windows.nsis.installerHooks`).
;
; Il modello include questo file prima di definire i propri nomi, e una riga
; che sta fuori da una macro leggerebbe solo ciò che è già definito: qui ci
; sono dunque soltanto macro. Il corpo di una macro è letto quando il modello
; la inserisce, nelle sue sezioni, dove quei nomi e le sue utilità esistono.

; La disinstallazione dell'account prima che il modello tolga un file e prima
; che chiuda l'applicazione: la stessa sequenza del foglio dell'applicazione
; (DA6), nella sua forma da riga di comando. Il disinstallatore non si ferma
; mai per un passo di Totum fallito -- lo dice e va avanti -- perché i file
; del programma devono andar via comunque: chi li ha chiesti li ha tolti.
!macro NSIS_HOOK_PREUNINSTALL
  ; In un aggiornamento (/UPDATE) non c'è nessuna disinstallazione, e il
  ; daemon l'ha già fermato l'aggiornamento dell'applicazione (DA7d).
  ${If} $UpdateMode <> 1
    ; L'istanza in esecuzione si chiude per prima, con il controllo del modello
    ; stesso: chiede all'utente, o la termina, e non va avanti se non si
    ; chiude. L'applicazione aperta continuerebbe a tenere in memoria le
    ; preferenze che la disinstallazione sta per togliere.
    !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
    ; La forma da riga di comando: telefoni, daemon, agenti, avvio al login,
    ; identità e log, preferenze. Esce con 0 se ogni passo è concluso, 1 se uno
    ; è fallito; il codice resta nei dettagli del disinstallatore.
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --uninstall' $0
    DetailPrint "Totum: ${MAINBINARYNAME}.exe --uninstall exited with $0"
  ${EndIf}
!macroend
