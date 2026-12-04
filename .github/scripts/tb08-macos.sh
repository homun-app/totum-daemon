#!/usr/bin/env bash
# TB-08 e T19 su macOS: isolamento della radice di stato fra due account (D3 P10-B).
#
# Esecuzione privilegiata, ammessa soltanto in un runner CI macOS effimero e
# GitHub-hosted:
#
#   sudo env TOTUM_TB08_CI=1 GITHUB_ACTIONS="$GITHUB_ACTIONS" \
#        RUNNER_ENVIRONMENT="$RUNNER_ENVIRONMENT" \
#        .github/scripts/tb08-macos.sh /percorso/totum-daemon
#
# Stesso contratto dell'harness Linux (tb08-linux.sh): due account standard
# effimeri creati con sysadminctl, daemon residente del primo account, ogni
# tentativo del secondo account su radice e file deve essere negato dal
# sistema, preceduto da un controllo positivo sullo stesso strumento; il
# secondo daemon sulla radice altrui esce con 1 senza prontezza; lo stato del
# primo resta identico. In più T19: voci ACL estese aggiunte dall'amministratore
# del runner, dirette, tramite un gruppo, marcate come ereditate e su un
# antenato, devono far rifiutare l'avvio anche con bit Unix restrittivi; dopo la
# rimozione dell'ACL lo stesso avvio deve tornare pronto, così il rifiuto è
# attribuibile alla sola voce aggiunta.
#
# Viene rimosso soltanto ciò che questa esecuzione ha creato e registrato:
# account e gruppi preesistenti non vengono toccati. Essere root non basta:
# macOS, il contesto CI dichiarato e la conferma TOTUM_TB08_CI=1 sono verificati
# prima di qualunque modifica. Non va mai eseguito con privilegi sul Mac
# personale.
#
# Esecuzione non privilegiata, senza account reali:
#
#   .github/scripts/tb08-macos.sh --self-test
#
# Il self-test valuta i controlli d'ambiente, i verdetti, il limite di tempo e
# la pulizia con comandi simulati. Con TB08_SELFTEST_PROBE=1 l'harness si ferma
# subito dopo i controlli d'ambiente, quindi neppure un'esecuzione privilegiata
# può creare account.
#
# Compatibile con bash 3.2, la shell di sistema di macOS.
#
# Esce 0 se tutte le verifiche passano, 1 su una verifica fallita, 2 su uso
# scorretto o ambiente inadeguato, 129/130/143 se interrotto da HUP, INT o TERM.

set -Eeuo pipefail
IFS=$'\n\t'

SCRIPT_PATH="$(cd "$(dirname "$0")" && pwd -P)/$(basename "$0")"
PROBE=${TB08_SELFTEST_PROBE:-}

BINARY=""
WORK=""
BINDIR=""
DAEMON_BIN=""
DAEMON_PID=""
USER_A=""
USER_B=""
UID_A=""
UID_B=""
GROUP_T19=""
HOME_A=""
HOME_B=""
STATE=""
STATE_PARENT=""
CONTROL_PARENT=""
OWN_TREE=""
DECOY=""
CLEANED=0
CREATED_ACCOUNTS=()
CREATED_GROUPS=()

say() { printf '%s\n' "$*"; }
pass() { printf 'PASS: %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
die_env() { printf 'AMBIENTE INADEGUATO: %s\n' "$*" >&2; exit 2; }

usage() {
  printf 'uso: %s /percorso/totum-daemon | --self-test\n' "$0" >&2
  exit 2
}

# ---------------------------------------------------------------------------
# Controlli d'ambiente. Nessuno modifica il sistema; l'ordine è parte della
# prova: il contesto CI è richiesto indipendentemente dai privilegi.
# ---------------------------------------------------------------------------

require_macos() {
  local os
  os=$(uname -s 2>/dev/null || printf 'sconosciuto')
  if [[ $os != Darwin ]]; then
    die_env "questo harness richiede macOS. Rilevato: $os"
  fi
}

require_ci_context() {
  if [[ ${TOTUM_TB08_CI:-} != 1 ]]; then
    die_env "TOTUM_TB08_CI=1 assente: questa prova crea account ed è ammessa solo in un ambiente effimero dichiarato"
  fi
  if [[ ${GITHUB_ACTIONS:-} != true && ${CI:-} != true ]]; then
    die_env "contesto CI non dichiarato a chi esegue: GITHUB_ACTIONS=true o CI=true devono attraversare sudo, il solo root non basta"
  fi
  if [[ ${RUNNER_ENVIRONMENT:-} != github-hosted ]]; then
    die_env "runner non dichiarato GitHub-hosted (RUNNER_ENVIRONMENT='${RUNNER_ENVIRONMENT:-non impostata}'): l'isolamento effimero non è garantito"
  fi
}

require_root() {
  if [[ $EUID -ne 0 ]]; then
    die_env "TB-08 richiede root per creare e rimuovere gli account effimeri"
  fi
}

require_tools() {
  local tool
  for tool in sysadminctl dscl dseditgroup sudo perl stat shasum find install \
    mktemp pkill id uname sed grep sort ls cat touch ln mv rm mkdir chmod chown; do
    if ! command -v "$tool" >/dev/null 2>&1; then
      die_env "strumento richiesto non disponibile: $tool"
    fi
  done
}

# ---------------------------------------------------------------------------
# Registro degli oggetti creati da questa esecuzione e cleanup idempotente.
# ---------------------------------------------------------------------------

account_exists() { id -u -- "$1" >/dev/null 2>&1; }

group_exists() { dscl . -read "/Groups/$1" PrimaryGroupID >/dev/null 2>&1; }

# Password effimera da un input finito. Il runner può far ereditare SIGPIPE
# ignorato: in quel caso `tr </dev/urandom | head` non termina mai, perché tr
# di BSD non si ferma sull'errore di scrittura. Il primo run di P10-B si è
# bloccato proprio qui.
new_password() {
  head -c 48 /dev/urandom | base64 | LC_ALL=C tr -dc 'A-Za-z0-9' | cut -c1-24
}

# Crea un account standard effimero e lo registra soltanto se è stato creato
# ora. Un account già presente è un ambiente inadeguato: non viene toccato.
create_account() { # $1 nome, $2 home
  local name=$1 home=$2 password uid
  if account_exists "$name"; then
    printf "l'account %s esisteva già prima di questa esecuzione: non viene creato né rimosso\n" "$name" >&2
    return 1
  fi
  # La password resta nel processo: non è stampata e l'account vive soltanto
  # nel runner effimero. Nessun login avviene con essa.
  password=$(new_password) || password=""
  if [[ ${#password} -lt 16 ]]; then
    printf 'generazione della password effimera fallita\n' >&2
    return 1
  fi
  if ! run_timeout 120 sysadminctl -addUser "$name" -fullName "Totum TB-08 $name" -password "$password" \
    -home "$home" -shell /bin/bash >/dev/null 2>&1; then
    printf "creazione dell'account %s fallita: nessun oggetto da registrare\n" "$name" >&2
    return 1
  fi
  if ! account_exists "$name"; then
    printf "account %s creato ma non risolubile: nessun oggetto da registrare\n" "$name" >&2
    return 1
  fi
  uid=$(id -u -- "$name" 2>/dev/null) || uid=""
  if [[ -z $uid ]]; then
    printf "uid dell'account %s illeggibile: la cleanup non potrebbe riconoscerlo\n" "$name" >&2
    return 1
  fi
  CREATED_ACCOUNTS+=("$name:$uid")
  if id -Gn -- "$name" 2>/dev/null | tr ' ' '\n' | grep -qx admin; then
    fail "l'account $name appartiene al gruppo admin: la prova richiede account standard"
  fi
  pass "account standard effimero creato e registrato per la pulizia: $name (uid $uid)"
}

# Crea un gruppo effimero con il secondo account come unico membro.
create_group() { # $1 nome, $2 membro
  local name=$1 member=$2
  if group_exists "$name"; then
    printf 'il gruppo %s esisteva già: non viene creato né rimosso\n' "$name" >&2
    return 1
  fi
  if ! dseditgroup -o create -r "Totum TB-08 $name" "$name" >/dev/null 2>&1; then
    printf 'creazione del gruppo %s fallita\n' "$name" >&2
    return 1
  fi
  CREATED_GROUPS+=("$name")
  if ! dseditgroup -o edit -a "$member" -t user "$name" >/dev/null 2>&1; then
    printf 'aggiunta di %s al gruppo %s fallita\n' "$member" "$name" >&2
    return 1
  fi
  pass "gruppo effimero creato e registrato per la pulizia: $name, membro $member"
}

uid_of() { # $1 nome -> uid registrato, o esito 1 se non creato da questa esecuzione
  local pair
  for pair in ${CREATED_ACCOUNTS[@]+"${CREATED_ACCOUNTS[@]}"}; do
    if [[ ${pair%%:*} == "$1" ]]; then
      printf '%s' "${pair##*:}"
      return 0
    fi
  done
  return 1
}

stop_daemon() {
  if [[ -z $DAEMON_PID ]]; then
    return 0
  fi
  if kill -0 "$DAEMON_PID" 2>/dev/null; then
    kill -TERM "$DAEMON_PID" 2>/dev/null
    local _i
    for _i in 1 2 3 4 5 6 7 8 9 10; do
      kill -0 "$DAEMON_PID" 2>/dev/null || break
      sleep 0.5
    done
    kill -KILL "$DAEMON_PID" 2>/dev/null
  fi
  wait "$DAEMON_PID" 2>/dev/null
  DAEMON_PID=""
}

cleanup() {
  if [[ $CLEANED -eq 1 ]]; then
    return 0
  fi
  CLEANED=1
  if [[ -n ${TB08_CLEANUP_LOG:-} ]]; then
    printf 'cleanup\n' >>"$TB08_CLEANUP_LOG" 2>/dev/null || true
  fi
  trap - EXIT
  trap '' INT TERM HUP
  set +e
  stop_daemon
  local pair name uid
  for name in ${CREATED_GROUPS[@]+"${CREATED_GROUPS[@]}"}; do
    dseditgroup -o delete "$name" >/dev/null 2>&1
  done
  for pair in ${CREATED_ACCOUNTS[@]+"${CREATED_ACCOUNTS[@]}"}; do
    name=${pair%%:*}
    uid=${pair##*:}
    pkill -KILL -u "$uid" 2>/dev/null
    sysadminctl -deleteUser "$name" >/dev/null 2>&1
    if id -u -- "$name" >/dev/null 2>&1; then
      dscl . -delete "/Users/$name" >/dev/null 2>&1
    fi
    if [[ -n $name && -d /Users/$name ]]; then
      rm -rf -- "/Users/$name"
    fi
  done
  if [[ -n $BINDIR ]]; then
    rm -rf -- "$BINDIR"
  fi
  if [[ -n $WORK ]]; then
    rm -rf -- "$WORK"
  fi
  return 0
}

on_signal() { # $1 segnale, $2 uscita convenzionale 128+n
  trap '' INT TERM HUP
  printf 'INTERROTTO: segnale %s ricevuto; la prova si ferma e viene pulito solo ciò che è stato creato\n' "$1" >&2
  cleanup
  exit "$2"
}

install_traps() {
  trap cleanup EXIT
  trap 'on_signal INT 130' INT
  trap 'on_signal TERM 143' TERM
  trap 'on_signal HUP 129' HUP
}

# ---------------------------------------------------------------------------
# Limite di tempo senza GNU timeout: 124 se scaduto, altrimenti l'uscita del
# comando. Alla scadenza il comando riceve TERM e, dopo due secondi, KILL.
# ---------------------------------------------------------------------------

run_timeout() { # $1 secondi, poi il comando
  local seconds=$1
  shift
  perl -e '
    my $seconds = shift @ARGV;
    my $pid = fork();
    die "fork: $!" unless defined $pid;
    if ($pid == 0) { exec { $ARGV[0] } @ARGV or exit 127; }
    local $SIG{ALRM} = sub {
      kill "TERM", $pid; sleep 2; kill "KILL", $pid; waitpid($pid, 0); exit 124;
    };
    alarm $seconds;
    waitpid($pid, 0);
    alarm 0;
    exit($? & 127 ? 128 + ($? & 127) : $? >> 8);
  ' "$seconds" "$@"
}

# ---------------------------------------------------------------------------
# Verdetti: diniego dimostrato e rifiuto operativo del daemon.
# ---------------------------------------------------------------------------

run_as_b() {
  if [[ -z ${USER_B:-} ]]; then
    env LC_ALL=C "$@"
  else
    sudo -u "$USER_B" -H env LC_ALL=C "$@"
  fi
}

# Codici con cui gli strumenti BSD segnalano un accesso negato. L'uscita da
# sola non basta: occorre anche la diagnosi del kernel.
denial_codes() { # $1 operazione -> codici ammessi; esito 1 se sconosciuta
  case $1 in
    list) printf '1 2' ;;
    read_config | read_identity | read_controllers | read_lock | open_lock | \
      create_file | create_link | rename | replace | chmod | swap_dir | acl) printf '1' ;;
    *) return 1 ;;
  esac
}

denial_evidenced() { # $1 uscita, $2 file di output, $3 operazione
  local code=$1 file=$2 op=$3 codes
  if ! codes=$(denial_codes "$op"); then
    return 1
  fi
  case " $codes " in
    *" $code "*) ;;
    *) return 1 ;;
  esac
  if (( code >= 128 )); then
    return 1
  fi
  if [[ ! -f $file ]]; then
    return 1
  fi
  if ! grep -q -e "Permission denied" -e "Operation not permitted" "$file"; then
    return 1
  fi
  return 0
}

deny_probe() { # $1 operazione, $2 bersaglio
  case $1 in
    list) run_as_b ls -- "$2" ;;
    read_config) run_as_b cat -- "$2/config.json" ;;
    read_identity) run_as_b cat -- "$2/identity.json" ;;
    read_controllers) run_as_b cat -- "$2/controllers.json" ;;
    read_lock) run_as_b cat -- "$2/state.lock" ;;
    open_lock) run_as_b bash -c 'exec 3>"$1/state.lock"' _ "$2" ;;
    create_file) run_as_b touch -- "$2/oggetto-esterno" ;;
    create_link) run_as_b ln -s /etc/passwd "$2/collegamento-esterno" ;;
    rename) run_as_b mv -- "$2" "$2.rinominato" ;;
    replace) run_as_b bash -c 'rm -rf -- "$1" && mkdir -- "$1"' _ "$2" ;;
    chmod) run_as_b chmod 0777 "$2" ;;
    acl) run_as_b chmod +a "everyone allow read" "$2" ;;
    swap_dir) run_as_b mv -- "$DECOY" "$2" ;;
    *)
      printf "operazione sconosciuta: %s\n" "$1" >&2
      return 64
      ;;
  esac
}

# Albero posseduto dal secondo account: dimostra che lo stesso strumento, sulla
# stessa forma di percorso, funziona quando il bersaglio è accessibile.
prepare_own_tree() {
  rm -rf -- "$OWN_TREE" "$OWN_TREE.rinominato" "$DECOY" 2>/dev/null || true
  if ! run_as_b mkdir -p "$OWN_TREE" "$DECOY"; then
    fail "il secondo account non può preparare il proprio albero di controllo"
  fi
  if ! run_as_b bash -c 'for f in config.json identity.json controllers.json state.lock; do : > "$1/$f"; done' _ "$OWN_TREE"; then
    fail "il secondo account non può creare i propri file di controllo"
  fi
  chmod 0755 "$OWN_TREE" "$DECOY"
}

must_be_denied() { # $1 descrizione, $2 operazione
  local description=$1 op=$2 code=0
  prepare_own_tree
  if [[ $op == swap_dir ]]; then
    rm -rf -- "$OWN_TREE"
  fi
  if ! deny_probe "$op" "$OWN_TREE" >"$WORK/control.log" 2>&1; then
    sed 's/^/  /' "$WORK/control.log" >&2
    fail "controllo positivo fallito su $description: l'harness non è sano e il diniego non dimostrerebbe nulla"
  fi
  prepare_own_tree
  if deny_probe "$op" "$STATE" >"$WORK/deny.log" 2>&1; then
    sed 's/^/  /' "$WORK/deny.log" >&2
    fail "$description: il tentativo del secondo account è riuscito"
  else
    code=$?
  fi
  if ! denial_evidenced "$code" "$WORK/deny.log" "$op"; then
    sed 's/^/  /' "$WORK/deny.log" >&2
    fail "$description: uscita $code non attribuibile a un accesso negato dal sistema per $op"
  fi
  pass "$description: accesso negato dal sistema (uscita $code)"
}

# Il rifiuto deve essere l'errore operativo del daemon (uscita 1), senza
# prontezza, con una diagnosi di proprietà o protezioni che nomina il percorso.
assert_daemon_refused() { # $1 uscita, $2 stderr, $3 percorso atteso nella diagnosi
  local code=$1 file=$2 path=$3
  if (( code != 1 )); then
    return 1
  fi
  if grep -q " pronto:" "$file"; then
    return 1
  fi
  if ! grep -q "avvio non riuscito" "$file"; then
    return 1
  fi
  if ! grep -qE "proprietario errato|modalità errata|protezione|Permission denied|Operation not permitted" "$file"; then
    return 1
  fi
  if ! grep -qF -- "$path" "$file"; then
    return 1
  fi
  return 0
}

refusal_label() { # $1 uscita -> diagnosi dell'esito inatteso
  case $1 in
    0) say "uscita 0: il daemon non ha rifiutato nulla" ;;
    1) say "uscita 1: errore operativo, il codice atteso" ;;
    2) say "uscita 2: uso scorretto degli argomenti, la prova non è conclusiva" ;;
    124) say "uscita 124: timeout, il daemon non termina e probabilmente è partito" ;;
    126) say "uscita 126: binario non eseguibile" ;;
    127) say "uscita 127: comando non disponibile" ;;
    *) say "uscita $1: inattesa" ;;
  esac
}

manifest() {
  local entry
  for entry in "$STATE"/* "$STATE"/.[!.]*; do
    [[ -e $entry || -L $entry ]] || continue
    stat -f '%N %HT %Lp %u %g %z %m' "$entry"
  done | LC_ALL=C sort
  find "$STATE" -maxdepth 1 -type f -exec shasum -a 256 {} + | LC_ALL=C sort
}

# ---------------------------------------------------------------------------
# Prova privilegiata.
# ---------------------------------------------------------------------------

new_suffix() { printf '%s%04d' "$$" $((RANDOM % 10000)); }

pick_names() {
  local attempt suffix
  for attempt in 1 2 3 4 5; do
    suffix=$(new_suffix)
    USER_A="t8a$suffix"
    USER_B="t8b$suffix"
    GROUP_T19="t8g$suffix"
    if ! account_exists "$USER_A" && ! account_exists "$USER_B" && ! group_exists "$GROUP_T19" \
      && [[ ! -e /Users/$USER_A && ! -e /Users/$USER_B ]]; then
      pass "nomi effimeri univoci scelti: $USER_A, $USER_B, gruppo $GROUP_T19"
      return 0
    fi
  done
  return 1
}

# Home e antenati della radice sono creati dall'harness, attraversabili e senza
# ACL ereditate dal modello di macOS: così ogni diniego dipende dalla sola
# radice di stato, che il daemon crea da sé.
prepare_home() { # $1 utente, $2 uid, $3 home
  local user=$1 uid=$2 home=$3
  install -d -m 0755 -o "$uid" -g staff "$home"
  chown "$uid":staff "$home"
  chmod 0755 "$home"
  chmod -N "$home" 2>/dev/null || true
  if [[ $user == "$USER_A" ]]; then
    install -d -m 0755 -o "$uid" -g staff "$home/Library" "$home/Library/Application Support"
    chmod -N "$home/Library" "$home/Library/Application Support" 2>/dev/null || true
  fi
}

start_daemon_a() {
  sudo -u "$USER_A" -H env LC_ALL=C HOME="$HOME_A" "$DAEMON_BIN" \
    >"$WORK/daemon-a.out" 2>"$WORK/daemon-a.err" &
  DAEMON_PID=$!
  local _i
  for _i in $(seq 1 300); do
    if grep -q " pronto:" "$WORK/daemon-a.err"; then
      return 0
    fi
    if ! kill -0 "$DAEMON_PID" 2>/dev/null; then
      break
    fi
    sleep 0.1
  done
  sed 's/^/  /' "$WORK/daemon-a.err" >&2
  return 1
}

stop_daemon_a_checked() {
  if ! kill -0 "$DAEMON_PID" 2>/dev/null; then
    fail "il daemon del primo account è terminato prima dell'arresto richiesto"
  fi
  kill -TERM "$DAEMON_PID"
  local _i stopped=0
  for _i in $(seq 1 100); do
    if ! kill -0 "$DAEMON_PID" 2>/dev/null; then
      stopped=1
      break
    fi
    sleep 0.1
  done
  if [[ $stopped -ne 1 ]]; then
    fail "il daemon del primo account non termina con SIGTERM"
  fi
  wait "$DAEMON_PID" 2>/dev/null || true
  DAEMON_PID=""
}

# T19: una voce ACL aggiunta dall'amministratore deve far rifiutare l'avvio;
# rimossa la voce, lo stesso avvio torna pronto.
t19_case() { # $1 descrizione, $2 percorso, $3 voce ACL, $4 opzione di chmod
  local description=$1 path=$2 entry=$3 flag=$4 status
  if ! chmod "$flag" "$entry" "$path" 2>"$WORK/acl.err"; then
    sed 's/^/  /' "$WORK/acl.err" >&2
    fail "T19 $description: impossibile aggiungere la voce ACL"
  fi
  if ! ls -led "$path" | grep -q .; then
    fail "T19 $description: la voce ACL non è leggibile"
  fi
  set +e
  run_timeout 15 sudo -u "$USER_A" -H env LC_ALL=C HOME="$HOME_A" "$DAEMON_BIN" \
    >"$WORK/t19.out" 2>"$WORK/t19.err"
  status=$?
  set -e
  chmod -N "$path"
  if ! assert_daemon_refused "$status" "$WORK/t19.err" "$path"; then
    ls -led "$path" | sed 's/^/  /' >&2
    sed 's/^/  /' "$WORK/t19.err" >&2
    refusal_label "$status"
    fail "T19 $description: l'avvio non è stato rifiutato come atteso (uscita $status)"
  fi
  if ! start_daemon_a; then
    fail "T19 $description: rimossa la voce, il daemon non torna pronto: il rifiuto non è attribuibile all'ACL"
  fi
  stop_daemon_a_checked
  pass "T19 $description: avvio rifiutato con la voce e pronto senza"
}

run_proof() {
  WORK=$(mktemp -d /tmp/totum-tb08.XXXXXX)
  BINDIR=$(mktemp -d /tmp/totum-tb08-bin.XXXXXX)
  chmod 0755 "$WORK" "$BINDIR"
  install -m 0755 "$BINARY" "$BINDIR/totum-daemon"
  DAEMON_BIN="$BINDIR/totum-daemon"
  install_traps

  if ! pick_names; then
    die_env "impossibile ottenere nomi di account e gruppo effimeri univoci"
  fi
  HOME_A="/Users/$USER_A"
  HOME_B="/Users/$USER_B"
  STATE_PARENT="$HOME_A/Library/Application Support"
  STATE="$STATE_PARENT/Totum"
  CONTROL_PARENT="$HOME_B/controls"
  OWN_TREE="$CONTROL_PARENT/totum-copy"
  DECOY="$CONTROL_PARENT/altrove"

  create_account "$USER_A" "$HOME_A" || die_env "primo account non ottenibile"
  UID_A=$(uid_of "$USER_A") || fail "registrazione del primo account persa"
  create_account "$USER_B" "$HOME_B" || die_env "secondo account non ottenibile"
  UID_B=$(uid_of "$USER_B") || fail "registrazione del secondo account persa"
  prepare_home "$USER_A" "$UID_A" "$HOME_A"
  prepare_home "$USER_B" "$UID_B" "$HOME_B"
  install -d -m 0755 -o "$UID_B" -g staff "$CONTROL_PARENT"

  # --- Primo account: stato e daemon residente ------------------------------
  if ! start_daemon_a; then
    cat "$WORK/daemon-a.out" >&2
    fail "il daemon del primo account non è diventato pronto"
  fi
  pass "il daemon del primo account è pronto e residente"

  local name before after status
  if [[ ! -d $STATE ]]; then
    fail "la radice di stato non esiste: $STATE"
  fi
  for name in config.json identity.json controllers.json state.lock; do
    if [[ ! -e $STATE/$name ]]; then
      fail "oggetto atteso assente: $name"
    fi
  done
  if [[ $(stat -f '%Lp %u' "$STATE") != "700 $UID_A" ]]; then
    fail "radice di stato inattesa: $(stat -f '%Lp %u' "$STATE")"
  fi
  if [[ $(stat -f '%Lp %u' "$STATE/state.lock") != "600 $UID_A" ]]; then
    fail "state.lock inatteso: $(stat -f '%Lp %u' "$STATE/state.lock")"
  fi
  if ls -led "$STATE" | sed -n '2,$p' | grep -q .; then
    ls -led "$STATE" | sed 's/^/  /' >&2
    fail "la radice creata dal daemon ha voci ACL estese"
  fi
  pass "radice 0700 senza ACL estese e state.lock 0600 del primo account"

  before=$(manifest)

  if ! run_as_b test -x "$HOME_A"; then
    fail "la home del primo account non è attraversabile dal secondo: la prova non sarebbe conclusiva"
  fi
  if ! run_as_b test -x "$STATE_PARENT"; then
    fail "gli antenati della radice non sono attraversabili dal secondo: la prova non sarebbe conclusiva"
  fi
  pass "home e antenati attraversabili dal secondo account"

  # --- T3 e T20: ogni tentativo del secondo account deve essere negato -------
  must_be_denied "elenco della radice di stato" list
  must_be_denied "lettura di config.json" read_config
  must_be_denied "lettura di identity.json" read_identity
  must_be_denied "lettura di controllers.json" read_controllers
  must_be_denied "lettura di state.lock" read_lock
  must_be_denied "apertura in scrittura di state.lock" open_lock
  must_be_denied "creazione di un file nella radice" create_file
  must_be_denied "creazione di un collegamento nella radice" create_link
  must_be_denied "rinomina della radice di stato" rename
  must_be_denied "svuotamento e ricreazione della radice" replace
  must_be_denied "modifica dei bit di protezione della radice" chmod
  must_be_denied "aggiunta di una voce ACL alla radice" acl
  must_be_denied "sostituzione della radice con un'altra directory" swap_dir

  # --- Secondo daemon sulla radice altrui -----------------------------------
  set +e
  run_timeout 15 sudo -u "$USER_B" -H env LC_ALL=C HOME="$HOME_A" "$DAEMON_BIN" \
    >"$WORK/daemon-b.out" 2>"$WORK/daemon-b.err"
  status=$?
  set -e
  if ! assert_daemon_refused "$status" "$WORK/daemon-b.err" "$STATE"; then
    sed 's/^/  /' "$WORK/daemon-b.err" >&2
    refusal_label "$status"
    fail "il secondo daemon non ha prodotto il rifiuto operativo atteso (uscita $status)"
  fi
  pass "secondo daemon: uscita 1 con diagnosi di proprietà o protezioni, nessuna prontezza"

  # --- Integrità e terminazione -------------------------------------------
  if [[ $(stat -f '%Lp %u' "$STATE") != "700 $UID_A" ]]; then
    fail "le protezioni della radice sono cambiate durante i tentativi"
  fi
  after=$(manifest)
  if [[ $before != "$after" ]]; then
    say "prima:" >&2
    printf '%s\n' "$before" | sed 's/^/  /' >&2
    say "dopo:" >&2
    printf '%s\n' "$after" | sed 's/^/  /' >&2
    fail "lo stato del primo account è cambiato dopo i tentativi"
  fi
  pass "integrità dello stato invariata dopo i tentativi"
  stop_daemon_a_checked
  pass "il daemon del primo account termina con SIGTERM"

  # --- T19: voci ACL estese aggiunte dall'amministratore --------------------
  create_group "$GROUP_T19" "$USER_B" || die_env "gruppo effimero non ottenibile"
  t19_case "lettura concessa al secondo account sulla radice" \
    "$STATE" "user:$USER_B allow list,search,read" +a
  t19_case "cancellazione dei figli concessa sulla radice" \
    "$STATE" "user:$USER_B allow delete_child" +a
  t19_case "modifica delle protezioni concessa sulla radice" \
    "$STATE" "user:$USER_B allow writesecurity" +a
  t19_case "lettura concessa tramite un gruppo sulla radice" \
    "$STATE" "group:$GROUP_T19 allow list,search,read" +a
  t19_case "voce marcata come ereditata sulla radice" \
    "$STATE" "user:$USER_B allow list,search,read" +ai
  t19_case "sostituzione dei figli concessa su un antenato" \
    "$STATE_PARENT" "user:$USER_B allow add_subdirectory,add_file,delete_child" +a
  t19_case "sostituzione dei figli concessa su un antenato tramite un gruppo" \
    "$STATE_PARENT" "group:$GROUP_T19 allow add_subdirectory,add_file,delete_child" +a

  say "TB-08 e T19 superati su macOS: oggetti creati e rimossi da questa esecuzione: ${CREATED_ACCOUNTS[*]} ${CREATED_GROUPS[*]}"
}

# ---------------------------------------------------------------------------
# Self-test non privilegiato: comandi simulati, nessun account reale.
# ---------------------------------------------------------------------------

ST_PASSED=0

st_pass() { ST_PASSED=$((ST_PASSED + 1)); pass "self-test: $*"; }

make_stubs() { # $1 directory, $2 valore di uname -s
  local dir=$1 osname=$2 tool
  install -d "$dir"
  printf '#!/bin/bash\nprintf "%%s\\n" "%s"\n' "$osname" >"$dir/uname"
  for tool in sysadminctl dscl dseditgroup pkill; do
    printf '#!/bin/bash\nprintf "%s %%s\\n" "$*" >>"${TB08_STUB_LOG:-/dev/null}"\nexit 0\n' "$tool" >"$dir/$tool"
  done
  chmod 0755 "$dir"/*
}

# Un rifiuto d'ambiente non deve invocare alcuno strumento di modifica.
st_env_refusal() { # $1 descrizione, $2 uname simulato, $3 TOTUM_TB08_CI, $4 GITHUB_ACTIONS, $5 RUNNER_ENVIRONMENT
  local box code log
  box=$(mktemp -d "$WORK/env.XXXXXX")
  make_stubs "$box/bin" "$2"
  log="$box/log"
  : >"$log"
  set +e
  env -i PATH="$box/bin:/usr/bin:/bin:/usr/sbin:/sbin" TB08_STUB_LOG="$log" \
    TOTUM_TB08_CI="$3" GITHUB_ACTIONS="$4" RUNNER_ENVIRONMENT="$5" \
    /bin/bash "$SCRIPT_PATH" /bin/true >"$box/out" 2>&1
  code=$?
  set -e
  if [[ $code -ne 2 ]]; then
    sed 's/^/  /' "$box/out" >&2
    fail "self-test: $1 doveva uscire con 2, uscita $code"
  fi
  if [[ -s $log ]]; then
    sed 's/^/  /' "$log" >&2
    fail "self-test: $1 ha invocato strumenti di modifica"
  fi
  st_pass "$1: uscita 2 senza modifiche"
}

st_verdicts() {
  local f="$WORK/verdict.log"
  printf 'ls: /x: Permission denied\n' >"$f"
  denial_evidenced 1 "$f" list || fail "self-test: diniego di ls non riconosciuto"
  printf 'cat: /x: Operation not permitted\n' >"$f"
  denial_evidenced 1 "$f" read_config || fail "self-test: diniego di cat non riconosciuto"
  ! denial_evidenced 2 "$f" read_config || fail "self-test: uscita 2 di cat accettata come diniego"
  ! denial_evidenced 124 "$f" list || fail "self-test: timeout accettato come diniego"
  ! denial_evidenced 137 "$f" list || fail "self-test: segnale accettato come diniego"
  ! denial_evidenced 1 "$f" sconosciuta || fail "self-test: operazione sconosciuta accettata"
  printf 'cat: /x: No such file or directory\n' >"$f"
  ! denial_evidenced 1 "$f" read_config || fail "self-test: file assente accettato come diniego"
  st_pass "verdetti di diniego: codici, segnali, timeout e testo del kernel"

  local root="/Users/t8a1/Library/Application Support/Totum"
  printf 'totum-daemon: avvio non riuscito: protezione ACL non valida per %s: voce estranea\n' "$root" >"$f"
  assert_daemon_refused 1 "$f" "$root" || fail "self-test: rifiuto ACL non riconosciuto"
  ! assert_daemon_refused 0 "$f" "$root" || fail "self-test: uscita 0 accettata"
  ! assert_daemon_refused 124 "$f" "$root" || fail "self-test: timeout accettato"
  ! assert_daemon_refused 1 "$f" "/altro" || fail "self-test: percorso diverso accettato"
  printf 'totum-daemon: avvio non riuscito: protezione ACL non valida per %s\ntotum-daemon pronto: x\n' "$root" >"$f"
  ! assert_daemon_refused 1 "$f" "$root" || fail "self-test: prontezza accettata come rifiuto"
  printf 'totum-daemon: avvio non riuscito: argomento sconosciuto %s\n' "$root" >"$f"
  ! assert_daemon_refused 1 "$f" "$root" || fail "self-test: diagnosi non pertinente accettata"
  st_pass "verdetti del daemon: uscita, prontezza, diagnosi e percorso"
}

st_timeout() {
  local code
  set +e
  run_timeout 1 /bin/sleep 5
  code=$?
  set -e
  [[ $code -eq 124 ]] || fail "self-test: limite di tempo non rispettato (uscita $code)"
  set +e
  run_timeout 5 /bin/sh -c 'exit 7'
  code=$?
  set -e
  [[ $code -eq 7 ]] || fail "self-test: uscita del comando non propagata (uscita $code)"
  set +e
  run_timeout 5 /bin/sh -c 'kill -KILL $$'
  code=$?
  set -e
  [[ $code -eq 137 ]] || fail "self-test: terminazione per segnale non propagata (uscita $code)"
  st_pass "limite di tempo: 124 alla scadenza, uscita e segnale propagati"
}

st_password() {
  local code out
  set +e
  out=$(trap '' PIPE; run_timeout 10 /bin/bash -c "$(declare -f new_password); new_password")
  code=$?
  set -e
  [[ $code -eq 0 ]] || fail "self-test: generazione della password non terminata con SIGPIPE ignorato (uscita $code)"
  [[ ${#out} -ge 16 ]] || fail "self-test: password effimera troppo corta (${#out} caratteri)"
  [[ $out =~ ^[A-Za-z0-9]+$ ]] || fail "self-test: password effimera con caratteri inattesi"
  st_pass "password effimera: termina anche con SIGPIPE ignorato"
}

st_cleanup() {
  local box log count
  box=$(mktemp -d "$WORK/clean.XXXXXX")
  make_stubs "$box/bin" Darwin
  log="$box/log"
  : >"$log"
  (
    export PATH="$box/bin:$PATH" TB08_STUB_LOG="$log" TB08_CLEANUP_LOG="$box/cleanups"
    CREATED_ACCOUNTS=("t8aregistrato:4242")
    CREATED_GROUPS=("t8gregistrato")
    WORK="" BINDIR="" DAEMON_PID=""
    CLEANED=0
    cleanup
    cleanup
  )
  count=$(grep -c '' "$box/cleanups" 2>/dev/null || true)
  [[ ${count:-0} -eq 1 ]] || fail "self-test: la pulizia è stata eseguita $count volte invece di una"
  grep -q '^sysadminctl -deleteUser t8aregistrato$' "$log" || fail "self-test: account registrato non rimosso"
  grep -q '^dseditgroup -o delete t8gregistrato$' "$log" || fail "self-test: gruppo registrato non rimosso"
  grep -q '^pkill -KILL -u 4242$' "$log" || fail "self-test: processi dell'account registrato non terminati"
  if grep -v -e 't8aregistrato' -e 't8gregistrato' -e '4242' "$log" | grep -q .; then
    sed 's/^/  /' "$log" >&2
    fail "self-test: la pulizia ha toccato oggetti non registrati"
  fi
  st_pass "pulizia: una sola volta, soltanto gli oggetti registrati"
}

st_own_tree() {
  OWN_TREE="$WORK/own/totum-copy"
  DECOY="$WORK/own/altrove"
  STATE="$WORK/own/totum-copy"
  USER_B=""
  local op
  for op in list read_config read_identity read_controllers read_lock open_lock \
    create_file create_link rename replace chmod acl swap_dir; do
    prepare_own_tree
    if [[ $op == swap_dir ]]; then
      rm -rf -- "$OWN_TREE"
    fi
    if ! deny_probe "$op" "$OWN_TREE" >"$WORK/control.log" 2>&1; then
      sed 's/^/  /' "$WORK/control.log" >&2
      fail "self-test: il controllo positivo $op non riesce su un albero proprio"
    fi
  done
  rm -rf -- "$WORK/own"
  st_pass "controlli positivi: ogni operazione riesce su un albero proprio"
}

self_test() {
  require_macos
  if [[ $EUID -eq 0 ]]; then
    die_env "il self-test non va eseguito come root: usa soltanto comandi simulati"
  fi
  WORK=$(mktemp -d "${TMPDIR:-/tmp}/tb08-macos-selftest.XXXXXX")
  trap 'rm -rf -- "$WORK"' EXIT
  st_env_refusal "esecuzione su Linux" Linux 1 true github-hosted
  st_env_refusal "esecuzione senza TOTUM_TB08_CI" Darwin "" true github-hosted
  st_env_refusal "esecuzione senza contesto CI" Darwin 1 "" github-hosted
  st_env_refusal "runner non GitHub-hosted" Darwin 1 true self-hosted
  st_env_refusal "esecuzione senza root" Darwin 1 true github-hosted
  st_verdicts
  st_timeout
  st_password
  st_cleanup
  st_own_tree
  say "self-test superato: $ST_PASSED verifiche"
}

# ---------------------------------------------------------------------------
# Ingresso.
# ---------------------------------------------------------------------------

main() {
  if [[ $# -ne 1 ]]; then
    usage
  fi
  if [[ $1 == --self-test ]]; then
    self_test
    return 0
  fi
  require_macos
  require_ci_context
  require_root
  require_tools
  if [[ -n $PROBE ]]; then
    say "PROBE: controlli d'ambiente superati, nessuna modifica eseguita"
    return 0
  fi
  BINARY=$1
  if [[ ! -f $BINARY || ! -x $BINARY ]]; then
    die_env "binario del daemon non eseguibile: $BINARY"
  fi
  run_proof
  cleanup
}

main "$@"
