# Rilascio

**Attuato il 19 dicembre 2026 con DA7b. Decisione: AD-062.** Riferimenti: la sezione DA7b di [desktop.md](desktop.md), AD-061 (DA7a, i pacchetti) e AD-063 (DA7c, le note di rilascio).

Il rilascio è una sequenza di atti del proprietario: una PR che cambia la versione e scrive le note, un tag su `main`, l'installazione della bozza che ne nasce, la pubblicazione. Due workflow fanno il resto e **nessuno dei due pubblica una release**: [`release.yml`](../.github/workflows/release.yml) porta dal tag a una release *in bozza* con i pacchetti dei tre sistemi, gli artefatti firmati dell'updater e le somme di controllo; [`release-manifest.yml`](../.github/workflows/release-manifest.yml), quando la bozza viene pubblicata, scrive `stable.json` e `beta.json` sul ramo orfano `update-manifests`. Nessuno dei due parte da una richiesta di pull, e i segreti entrano soltanto nei job che li usano.

Qui non c'è nessun valore segreto: i nomi dei segreti e il modo di crearli.

## Schema

1. **Preparazione, una volta sola**: la chiave degli aggiornamenti, i segreti di GitHub, il ramo `update-manifests` (sotto).
2. **La PR di rilascio**: la versione nei quattro posti e le note di rilascio.
3. **Il tag** su `main`: il workflow `Release` costruisce e riempie la bozza.
4. **La bozza si installa** sui tre sistemi, dal proprietario o da chi lo sostituisce.
5. **La pubblicazione**, dall'interfaccia di GitHub: il workflow `Release manifests` aggiorna i canali.

## 1. Preparazione

### La chiave degli aggiornamenti

Sul proprio computer, dalla cartella dell'applicazione:

```sh
cd apps/desktop
pnpm tauri signer generate --ci -p '<password>' -w ~/.tauri/totum-updater.key
```

Nascono `~/.tauri/totum-updater.key` — la chiave privata, leggibile dal solo account — e `~/.tauri/totum-updater.key.pub`. `--ci` evita le domande; con `-p ''` la chiave non ha password.

- **La chiave pubblica** è il contenuto di `totum-updater.key.pub`, una riga in base64: va in `plugins.updater.pubkey` di `apps/desktop/src-tauri/tauri.conf.json`, in una PR verso `main`. Starà in ogni pacchetto e serve soltanto a verificare. `node scripts/release-artifacts.mjs --check-pubkey` dice se è una chiave valida.
- **La chiave privata** non entra mai nel repository, in un log, in una release né in una chat: va in un luogo sicuro, con un backup. Chi la perde, o ne perde la password, non può più aggiornare nessuna installazione esistente: si torna a installare a mano.

### I segreti e la variabile

In Impostazioni del repository › *Secrets and variables* › *Actions*. Segreti del repository, non dell'ambiente: l'environment `release` li riceve lo stesso.

| Nome | Segreto o variabile | Contenuto | Quando serve |
| --- | --- | --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | segreto | Il contenuto del file `totum-updater.key` | Sempre |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | segreto | La password scelta generando la chiave | Se la chiave ne ha una |
| `APPLE_CERTIFICATE` | segreto | Il `.p12` di un certificato «Developer ID Application», in base64: `openssl base64 -A -in cert.p12` | Per firmare e notarizzare su macOS |
| `APPLE_CERTIFICATE_PASSWORD` | segreto | La password d'esportazione del `.p12` | Con il certificato |
| `APPLE_TEAM_ID` | segreto | Il team dell'account Apple Developer | Con il certificato |
| `APPLE_API_ISSUER`, `APPLE_API_KEY` | segreti | Una chiave API di App Store Connect: l'issuer e l'identificatore della chiave | Per notarizzare, con il certificato; in alternativa ad Apple ID e password |
| `APPLE_API_PRIVATE_KEY` | segreto | Il file `.p8` della chiave API, in base64: `openssl base64 -A -in AuthKey_<identificatore>.p8` | Con la chiave API |
| `APPLE_ID`, `APPLE_PASSWORD` | segreti | Un Apple ID con una password specifica per le app | L'alternativa alla chiave API |
| `WINDOWS_CERTIFICATE` | segreto | Il `.pfx` del certificato di firma del codice, in base64: da Windows, `certutil -encode certificate.pfx base64cert.txt` | Per firmare su Windows |
| `WINDOWS_CERTIFICATE_PASSWORD` | segreto | La password d'esportazione del `.pfx` | Con il certificato |
| `WINDOWS_TIMESTAMP_URL` | **variabile** | L'indirizzo del server di datazione del certificato, quello che dice l'autorità (per esempio `http://timestamp.digicert.com`) | Con il certificato: non è un segreto, ma non sta nel repository |

- I segreti dell'**aggiornamento** sono obbligatori: senza `TAURI_SIGNING_PRIVATE_KEY` il workflow si ferma in `check`, prima di costruire, perché una release senza firme non aggiornerebbe nessuno.
- Quelli della **firma del codice** sono facoltativi. Senza, macOS si firma ad hoc — il pacchetto gira, ma Gatekeeper lo presenta come non verificato e non è notarizzato — e Windows non si firma: SmartScreen avvisa. Il primo rilascio pubblico li esige; una bozza di prova no.
- Su macOS, con il certificato, la notarizzazione chiede il team e *o* Apple ID con password *o* la chiave API completa: un insieme incompleto ferma il job prima di costruire, con un messaggio che dice cosa manca. Altrimenti Tauri salterebbe la notarizzazione in silenzio.
- Su Windows, con il certificato, serve anche la variabile: la firma senza datazione vale soltanto finché il certificato non scade.

Per crearli senza lasciarli nella storia del terminale o in un file:

```sh
gh secret set TAURI_SIGNING_PRIVATE_KEY < ~/.tauri/totum-updater.key
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD     # chiede il valore e non lo mostra
openssl base64 -A -in cert.p12 | gh secret set APPLE_CERTIFICATE
openssl base64 -A -in AuthKey_ABC123DEF4.p8 | gh secret set APPLE_API_PRIVATE_KEY
gh variable set WINDOWS_TIMESTAMP_URL --body '<indirizzo del server di datazione>'
```

### L'environment `release`, facoltativo

Il job che costruisce dichiara l'environment `release`; GitHub lo crea al primo utilizzo, senza regole. Chi vuole può dargli un revisore obbligatorio — Impostazioni › *Environments* › `release` › *Required reviewers* —: i segreti arrivano al workflow soltanto dopo un'approvazione, mentre i controlli e la bozza sono già fatti.

### Il ramo `update-manifests`, una volta sola

I manifest dei canali stanno a due indirizzi fissi, su un ramo orfano che il workflow ricrea a ogni pubblicazione:

- `https://raw.githubusercontent.com/homun-app/totum-daemon/update-manifests/stable.json`
- `https://raw.githubusercontent.com/homun-app/totum-daemon/update-manifests/beta.json`

DA7b lo crea con i due manifest vuoti, così gli indirizzi rispondono fin dal primo pacchetto: nel clone del proprietario è il ramo locale `update-manifests`, da spedire una volta con `git push origin update-manifests`. Se non c'è, si rifà:

```sh
git checkout --orphan update-manifests
git rm -rf -q .
node apps/desktop/scripts/release-manifest.mjs --empty --out .
git add stable.json beta.json
git commit -m "chore(desktop): manifest vuoti dei canali dell'updater (DA7b, AD-062)"
git push origin update-manifests
git checkout main
```

## 2. La PR di rilascio

- La versione vive in quattro posti che devono coincidere: `[workspace.package]` del `Cargo.toml` della radice, il `Cargo.toml` dell'applicazione, `version` di `tauri.conf.json` e `version` di `package.json`. `node apps/desktop/scripts/check-versions.mjs` le confronta; lo fa anche la CI.
- Le note della versione si scrivono nella stessa PR, in entrambe le lingue (`src-tauri/resources/release-notes/en.json` e `it.json`), come prima voce di `releases`: `node apps/desktop/scripts/release-notes.mjs --check --version <versione>` lo esige.
- Il canale viene dal tag, non dalla versione: `vX.Y.Z-beta.N` e `vX.Y.Z-rc.N` sono Beta, `vX.Y.Z` è Stable. La versione dei quattro posti è quella del tag senza il `v`: `0.1.0-beta.1` nei quattro posti, `v0.1.0-beta.1` come tag. Un pre-rilascio di un altro genere, `-alpha.1`, non è un canale, e un tag non porta metadati di build (`+…`): `check` li rifiuta.

## 3. Dal tag alla bozza

Con la PR unita:

```sh
git checkout main && git pull
git tag -a v0.1.0-beta.1 -m 'Totum 0.1.0-beta.1'
git push origin v0.1.0-beta.1
```

Il push del tag avvia `Release`. Un secondo push dello stesso tag aspetta il primo.

1. **`check`**, in secondi e senza segreti: il commit del tag sta su `main`; il tag è `v` più la versione dei quattro posti; è il tag di un canale; le note della versione ci sono in entrambe le lingue, concordanti, e la prima è quella del tag; `plugins.updater.pubkey` è una chiave pubblica minisign valida; il segreto `TAURI_SIGNING_PRIVATE_KEY` c'è — ne guarda la presenza, mai il valore. Un controllo rosso ferma tutto.
2. **`prepare`**: crea la release in bozza con `gh release create`, titolo «Totum <v>», `--prerelease` per il canale Beta, e per corpo la sezione inglese delle note (`release-notes.mjs --notes <v>`). Se trova già una bozza con quel tag — un run ripetuto — la riusa; se trova una release *pubblicata* con quel tag, si ferma: un tag non si rilascia due volte.
3. **`build`**, su macOS, Linux e Windows in parallelo: i sidecar, poi il controllo della chiave — si firma un file di prova con la chiave segreta e la firma si verifica con la chiave pubblica del repository, legata alla versione del tag; una chiave che non corrisponde ferma tutto in secondi —, poi i certificati quando ci sono, poi `tauri-apps/tauri-action`, che costruisce con `tauri build` e carica nella bozza i pacchetti e i file `.sig`. Alla fine ogni job controlla che gli artefatti dell'updater ci siano tutti e che le loro firme verifichino con la chiave pubblica e dichiarino la versione del tag, su macOS verifica la firma del pacchetto con `codesign --verify --deep --strict`, e carica le somme di controllo del sistema.

**La release resta in bozza.** Un run rosso in `build` si riprende con *Re-run failed jobs*: la bozza si riusa e gli artefatti con lo stesso nome si sostituiscono. Un `check` rosso si corregge prima di ricreare il tag: `git tag -d <tag>`, `git push --delete origin <tag>`, la correzione su `main`, un tag nuovo.

### Che cosa c'è nella bozza

| Sistema | File | Note |
| --- | --- | --- |
| macOS | `Totum_<v>_universal.dmg` | L'immagine, firmata ad hoc o con il certificato, notarizzata con i segreti di macOS |
| | `Totum_<v>_universal.app.tar.gz`, `Totum_<v>_universal.app.tar.gz.sig` | L'artefatto dell'updater, per entrambe le architetture: la sua firma è quella delle due chiavi `darwin` del manifest |
| | `SHA256SUMS-macos.txt` | |
| Windows | `Totum_<v>_x64-setup.exe`, `Totum_<v>_x64-setup.exe.sig` | L'installer NSIS, firmato col certificato se c'è; la sua firma è quella della chiave `windows-x86_64-nsis` |
| | `SHA256SUMS-windows.txt` | |
| Linux | `Totum_<v>_amd64.deb`, `Totum_<v>_amd64.deb.sig` | Il pacchetto Debian, che `totum` mette nel `PATH` |
| | `Totum_<v>_amd64.AppImage`, `Totum_<v>_amd64.AppImage.sig` | L'AppImage |
| | `SHA256SUMS-linux.txt` | |

Le somme sono nel formato di `sha256sum`: `<somma>  <nome del file>`, una riga per file e per firma.

## 4. Installare la bozza

Dalla pagina della release (le bozze si vedono soltanto con accesso in scrittura al repository):

1. Scaricare i file di un sistema e la sua `SHA256SUMS-<sistema>.txt`, poi `shasum -a 256 -c SHA256SUMS-macos.txt` su macOS, `sha256sum -c SHA256SUMS-linux.txt` su Linux, `Get-FileHash` su Windows.
2. Con i segreti della firma del codice, controllare che il pacchetto sia firmato: da `Totum.app`, nel DMG montato in sola lettura, `codesign --verify --deep --strict` e `spctl --assess --type execute` accettano; su Windows `Get-AuthenticodeSignature Totum_<v>_x64-setup.exe` dà `Valid` (o `signtool verify /pa /v`, dall'SDK di Windows).
3. Installare come farebbe chi usa Totum — Applicazioni su macOS, l'installer su Windows, il `.deb` o l'AppImage su Linux — e provare ciò che la release cambia, con un telefono già associato: al primo avvio l'applicazione vede la radice di stato di prima, e i telefoni si ricollegano.

## 5. Pubblicare

Pubblicare è un atto del proprietario, dall'interfaccia di GitHub: *Drafts* › *Edit* › *Publish release*. Una Beta resta contrassegnata come *pre-release*; di una Stable, *Set as the latest version*.

La pubblicazione avvia `Release manifests`: legge l'elenco delle release pubblicate e i loro file `.sig`, sceglie per ogni canale la release più recente, e scrive `stable.json` e `beta.json` su `update-manifests`, ricreando il ramo (un commit, due file, nessuna cronologia). Se una delle cinque piattaforme manca, o una firma non ha il suo file nella stessa release, non scrive nulla e il job è rosso: meglio un canale fermo che un aggiornamento rotto.

Per ripetere la pubblicazione — un asset sostituito a mano, un run da rifare —: *Actions* › *Release manifests* › *Run workflow*, con il tag della release pubblicata.

### I canali

- `stable.json` descrive la release pubblicata più recente il cui tag non è né `-beta.N` né `-rc.N`; `beta.json` la più recente in assoluto, Beta o Stable. Chi sta su una Beta riceve anche la Stable che la supera — nel semver `1.0.0` viene dopo `1.0.0-beta.3` —; chi sta su Stable non riceve mai una Beta.
- L'ordine di pubblicazione non conta: i canali si ricalcolano ogni volta sull'elenco delle release pubblicate. Pubblicare una Beta più vecchia della Stable corrente non cambia `beta.json`.
- Le chiavi di `platforms` nominano anche il formato, così un'installazione da `.deb` non riceve mai l'AppImage: `darwin-aarch64-app`, `darwin-x86_64-app`, `windows-x86_64-nsis`, `linux-x86_64-appimage`, `linux-x86_64-deb`.
- Ogni firma dichiara, nel commento fidato, la versione per cui è stata fatta: è ciò che `tauri signer sign --app-version` lega alla firma, e il workflow lo pretende in ogni artefatto. L'updater dell'applicazione lo pretende a sua volta (DA7d, AD-064: `plugins.updater.requireSignedVersion` è acceso) e rifiuta come non verificato un aggiornamento la cui versione annunciata non è quella firmata.

## Quando qualcosa si ferma

| Dove | Perché | Che fare |
| --- | --- | --- |
| `check` | `plugins.updater.pubkey manca o è vuota` | Generare la chiave (sopra) e mettere la pubblica nella configurazione, in una PR verso `main`, poi ricreare il tag |
| `check` | `TAURI_SIGNING_PRIVATE_KEY non c'è` | Creare il segreto con il contenuto di `totum-updater.key` |
| `check` | `il tag "…" non è "v" seguito dalla versione` | Le quattro versioni non sono quella del tag: correggere su `main` e ricreare il tag |
| `check` | `non è un tag di rilascio` | Il pre-rilascio non è `beta.N` né `rc.N` |
| `check` | `release-notes: …` | Le note della versione mancano in una lingua, non concordano o la prima è un'altra |
| `prepare` | `è già una release pubblicata` | Il tag è già uscito: serve un'altra versione |
| `build` | `la firma è di un'altra chiave` | Il segreto della chiave privata non è la coppia di `plugins.updater.pubkey`: una delle due è sbagliata |
| `build`, macOS | `Segreti di macOS incompleti` | Manca uno dei segreti della notarizzazione: il messaggio dice quali vanno insieme |
| `build`, Windows | `manca la variabile WINDOWS_TIMESTAMP_URL` | Creare la variabile del repository (sopra) |
| `Release manifests` | `manca <piattaforma>` oppure `è una firma senza il suo file` | Un asset manca o è stato caricato a mano: correggere gli asset della release e ripetere il workflow con il tag |
| `Release manifests` | `non è una release pubblicata` | Il tag dato a `Run workflow` non è una release pubblicata, o è ancora una bozza |

## La rotazione della chiave, documentata e non attuata

L'updater di Tauri conosce una chiave pubblica sola per pacchetto, e la porta con sé: una chiave si ruota soltanto attraverso una release che faccia da ponte.

1. Generare la coppia nuova, come sopra, con un altro nome.
2. Fare una release **firmata con la chiave vecchia** — è quella che le installazioni esistenti sanno verificare — il cui pacchetto porta in `plugins.updater.pubkey` la chiave **pubblica nuova**. Chi si aggiorna a quella release, da lì in poi verifica con la nuova.
3. Firmare le release successive con la chiave privata nuova: cambiare i segreti `TAURI_SIGNING_PRIVATE_KEY` e la sua password prima della release che segue il ponte.
4. Chi è rimasto a una versione precedente al ponte non riceve più aggiornamenti: reinstalla a mano. Vale anche per una chiave privata persa: non c'è modo di far accettare a un pacchetto una chiave che non portava.

**Il workflow di oggi si fermerebbe al ponte**, e è voluto: `build` verifica la chiave segreta contro `plugins.updater.pubkey` del pacchetto, e nella release ponte le due non sono una coppia. Quando servirà ruotare, il ponte sarà una modifica del workflow con la sua decisione — un elenco di chiavi pubbliche ammesse, per quella sola release —, non un'interruzione del controllo.

## Sicurezza

- I due workflow partono soltanto dal push di un tag, dall'evento `release` e a mano: mai da `pull_request` né da `pull_request_target`. Un contributore esterno non può far arrivare i segreti a un codice suo.
- I job dichiarano i permessi: `contents: write` soltanto a chi scrive la release; `check` ha `contents: read` e nessun segreto, nemmeno per valore.
- Nessun passo stampa l'ambiente. I segreti entrano nell'ambiente di `tauri build` soltanto quando esistono — un passo con `if: env.<nome>` li scrive in `$GITHUB_ENV` —, così a Tauri non arrivano mai valori vuoti, e il file `.p8` dell'API di Apple nasce in una cartella temporanea del runner, che è effimero.
- Nessun workflow pubblica una release né tocca un tag. I manifest escono soltanto dopo la pubblicazione, che resta dell'uomo.
- Ogni artefatto dell'updater viene verificato, prima del caricamento definitivo, con la chiave pubblica del repository: la release non può contenere un pacchetto che un'installazione rifiuterebbe.

## Gli script

- `apps/desktop/scripts/release-artifacts.mjs`: la chiave pubblica (`--check-pubkey`), gli artefatti di un sistema con i nomi della release (`--list`), le firme verificate (`--verify`), le somme (`--checksums`). La logica sta in `scripts/lib/release-artifacts.mjs`, la verifica minisign in `scripts/lib/minisign.mjs` (Ed25519 e BLAKE2b della libreria di Node: nessuna dipendenza).
- `apps/desktop/scripts/release-manifest.mjs`: il canale di un tag (`--channel`), i due manifest vuoti (`--empty`), i manifest delle release pubblicate (`--releases`, `--signatures`, `--out`, `--tag`). La logica sta in `scripts/lib/release-manifest.mjs`.

Le prove sono `release-artifacts.test.mjs` e `release-manifest.test.mjs`, dentro `pnpm test` dopo Vitest. I workflow si provano con la prima esecuzione vera: l'[Accettazione di DA7b](desktop.md#da7b--rilascio).
