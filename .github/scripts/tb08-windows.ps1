#Requires -Version 7.0
<#
.SYNOPSIS
TB-08 e T19 su Windows: isolamento della radice di stato fra due account
(D3 P10-B).

.DESCRIPTION
Stesso contratto dell'harness Linux (tb08-linux.sh) e di quello macOS
(tb08-macos.sh). Due account locali standard effimeri; il daemon del primo
account e' residente con il suo token e il suo LOCALAPPDATA; il secondo
account, con il proprio token, tenta ogni operazione prima su un albero
proprio (controllo positivo) e poi sulla radice altrui, dove ogni tentativo
deve essere negato dal sistema con ERROR_ACCESS_DENIED; il secondo daemon
sulla radice altrui esce con 1 senza prontezza; lo stato del primo resta
identico. Gli antenati della radice ricevono dall'amministratore del runner
soltanto lettura e attraversamento per il secondo account, sulla sola
cartella: cosi' il diniego dipende dalla DACL della radice.

T19: voci DACL aggiunte dal proprietario, dirette, tramite un gruppo locale ed
ereditabili su un antenato, devono far rifiutare l'avvio del daemon; rimossa
la voce, lo stesso avvio torna pronto.

Lo script rifiuta di funzionare fuori da un runner GitHub-hosted dichiarato
(TOTUM_TB08_CI=1, GITHUB_ACTIONS o CI, RUNNER_ENVIRONMENT=github-hosted) e
senza privilegi di amministratore. Rimuove soltanto gli account, il gruppo, i
profili e l'albero che ha creato. Non va mai eseguito su un computer
personale.

Con -SelfTest valuta verdetti e controlli d'ambiente su dati simulati, senza
privilegi e senza modifiche. Con TB08_SELFTEST_PROBE=1 si ferma subito dopo i
controlli d'ambiente.

Esce 0 se tutte le verifiche passano, 1 su una verifica fallita, 2 su uso
scorretto o ambiente inadeguato.
#>
[CmdletBinding()]
param(
    [string] $Daemon = '',
    [switch] $SelfTest,
    [int] $StepTimeoutSeconds = 120
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$script:agentSource = Join-Path $PSScriptRoot 'tb08-windows-agent.ps1'
$script:powerShell = (Get-Process -Id $PID).Path
$script:work = ''
$script:bin = ''
$script:logs = ''
$script:accounts = [System.Collections.Generic.List[object]]::new()
$script:groupName = ''
$script:daemonProcess = $null
$script:passed = 0

# Le eccezioni d'ambiente portano questo prefisso: l'uscita e' 2, non 1.
$script:envMarker = 'AMBIENTE INADEGUATO: '

function Write-Pass {
    param([Parameter(Mandatory = $true)][string] $Text)
    $script:passed++
    Write-Host "PASS: $Text"
}

# ---------------------------------------------------------------------------
# Verdetti puri, valutati anche dal self-test.
# ---------------------------------------------------------------------------

# Restituisce il motivo per cui l'ambiente non e' ammesso, o $null.
function Get-EnvironmentRefusal {
    param([Parameter(Mandatory = $true)][hashtable] $State)
    if (-not $State.IsWindows) { return 'TB-08 Windows richiede Windows' }
    if ($State.TotumCi -ne '1') { return 'TOTUM_TB08_CI=1 assente: la prova crea account ed e'' ammessa solo in un ambiente effimero dichiarato' }
    if ($State.GithubActions -ne 'true' -and $State.Ci -ne 'true') { return 'contesto CI non dichiarato: GITHUB_ACTIONS=true o CI=true' }
    if ($State.RunnerEnvironment -ne 'github-hosted') { return "runner non dichiarato GitHub-hosted (RUNNER_ENVIRONMENT='$($State.RunnerEnvironment)')" }
    if (-not $State.IsAdministrator) { return 'servono privilegi di amministratore per creare e rimuovere gli account effimeri' }
    return $null
}

# Una voce della matrice e' valida solo se il controllo positivo riesce e il
# tentativo sulla radice altrui fallisce per accesso negato dal sistema.
function Get-MatrixViolation {
    param([Parameter(Mandatory = $true)] $Entry)
    if (-not $Entry.control.ok) {
        return "controllo positivo fallito ($($Entry.control.type) $($Entry.control.hresult)): l'harness non e' sano e il diniego non dimostrerebbe nulla"
    }
    if ($Entry.deny.ok) { return 'il tentativo del secondo account e'' riuscito' }
    if (-not $Entry.deny.denied) {
        return "errore non attribuibile a un accesso negato: $($Entry.deny.type) $($Entry.deny.hresult) $($Entry.deny.message)"
    }
    return $null
}

function Test-DaemonRefused {
    param([int] $ExitCode, [string] $StdErr, [string] $ExpectedPath)
    if ($ExitCode -ne 1) { return $false }
    if ($StdErr -match ' pronto:') { return $false }
    if ($StdErr -notmatch 'avvio non riuscito') { return $false }
    if ($StdErr -notmatch 'proprietario errato|protezione|pu. sostituire|accesso negato|Accesso negato|Access is denied') { return $false }
    if ($StdErr.IndexOf($ExpectedPath, [System.StringComparison]::OrdinalIgnoreCase) -lt 0) { return $false }
    return $true
}

# ---------------------------------------------------------------------------
# Self-test.
# ---------------------------------------------------------------------------

function Invoke-SelfTest {
    $good = @{ IsWindows = $true; TotumCi = '1'; GithubActions = 'true'; Ci = ''; RunnerEnvironment = 'github-hosted'; IsAdministrator = $true }
    if ($null -ne (Get-EnvironmentRefusal -State $good)) { throw 'self-test: ambiente valido rifiutato' }
    foreach ($case in @(
            @{ IsWindows = $false }, @{ TotumCi = '' }, @{ GithubActions = ''; Ci = '' },
            @{ RunnerEnvironment = 'self-hosted' }, @{ IsAdministrator = $false })) {
        $state = $good.Clone()
        foreach ($key in $case.Keys) { $state[$key] = $case[$key] }
        if ($null -eq (Get-EnvironmentRefusal -State $state)) { throw "self-test: ambiente inadeguato accettato ($($case.Keys -join ','))" }
    }
    Write-Pass 'self-test: controlli d''ambiente'

    $ok = [pscustomobject]@{ ok = $true; denied = $false; type = ''; hresult = ''; message = '' }
    $denied = [pscustomobject]@{ ok = $false; denied = $true; type = 'System.UnauthorizedAccessException'; hresult = '0x80070005'; message = 'Access denied' }
    $sharing = [pscustomobject]@{ ok = $false; denied = $false; type = 'System.IO.IOException'; hresult = '0x80070020'; message = 'in uso' }
    if ($null -ne (Get-MatrixViolation -Entry ([pscustomobject]@{ op = 'list'; control = $ok; deny = $denied }))) { throw 'self-test: diniego valido respinto' }
    if ($null -eq (Get-MatrixViolation -Entry ([pscustomobject]@{ op = 'list'; control = $ok; deny = $ok }))) { throw 'self-test: tentativo riuscito accettato' }
    if ($null -eq (Get-MatrixViolation -Entry ([pscustomobject]@{ op = 'list'; control = $ok; deny = $sharing }))) { throw 'self-test: violazione di condivisione accettata come diniego' }
    if ($null -eq (Get-MatrixViolation -Entry ([pscustomobject]@{ op = 'list'; control = $denied; deny = $denied }))) { throw 'self-test: controllo positivo fallito accettato' }
    Write-Pass 'self-test: verdetti della matrice'

    $root = 'C:\Users\t8a1\AppData\Local\TotumDaemon'
    $refusal = "totum-daemon: avvio non riuscito: protezione ACL non valida per ${root}: voce estranea"
    if (-not (Test-DaemonRefused -ExitCode 1 -StdErr $refusal -ExpectedPath $root)) { throw 'self-test: rifiuto valido respinto' }
    if (Test-DaemonRefused -ExitCode 0 -StdErr $refusal -ExpectedPath $root) { throw 'self-test: uscita 0 accettata' }
    if (Test-DaemonRefused -ExitCode 1 -StdErr "$refusal`ntotum-daemon pronto: x" -ExpectedPath $root) { throw 'self-test: prontezza accettata' }
    if (Test-DaemonRefused -ExitCode 1 -StdErr $refusal -ExpectedPath 'C:\altro') { throw 'self-test: percorso diverso accettato' }
    if (Test-DaemonRefused -ExitCode 1 -StdErr "totum-daemon: avvio non riuscito: argomento sconosciuto $root" -ExpectedPath $root) { throw 'self-test: diagnosi non pertinente accettata' }
    Write-Pass 'self-test: verdetti del daemon'
    Write-Host "self-test superato: $($script:passed) verifiche"
}

# ---------------------------------------------------------------------------
# Account, processi e pulizia.
# ---------------------------------------------------------------------------

function New-EphemeralAccount {
    param([Parameter(Mandatory = $true)][string] $Name)
    if (Get-LocalUser -Name $Name -ErrorAction SilentlyContinue) {
        throw ($script:envMarker + "l'account $Name esiste gia' e non viene toccato")
    }
    $password = [Guid]::NewGuid().ToString('N') + '!Aa1'
    $secure = ConvertTo-SecureString -String $password -AsPlainText -Force
    $account = New-LocalUser -Name $Name -Password $secure -PasswordNeverExpires -AccountNeverExpires -Description 'Totum CI ephemeral TB-08 account'
    $entry = [pscustomobject]@{
        Name       = $Name
        Sid        = $account.SID.Value
        Credential = [System.Management.Automation.PSCredential]::new("$env:COMPUTERNAME\$Name", $secure)
        Profile    = ''
    }
    $script:accounts.Add($entry)
    $users = Get-LocalGroup -SID 'S-1-5-32-545'
    if (-not (@(Get-LocalGroupMember -Group $users -ErrorAction SilentlyContinue) | Where-Object { $_.SID.Value -eq $entry.Sid })) {
        Add-LocalGroupMember -Group $users -Member $Name
    }
    $admins = Get-LocalGroup -SID 'S-1-5-32-544'
    if (@(Get-LocalGroupMember -Group $admins -ErrorAction SilentlyContinue) | Where-Object { $_.SID.Value -eq $entry.Sid }) {
        throw "l'account $Name appartiene agli amministratori: la prova richiede account standard"
    }
    Write-Pass "account standard effimero creato e registrato per la pulizia: $Name ($($entry.Sid))"
    return $entry
}

function Start-AsAccount {
    param(
        [Parameter(Mandatory = $true)] $Account,
        [Parameter(Mandatory = $true)][string] $Label,
        [Parameter(Mandatory = $true)][string[]] $AgentArguments
    )
    $arguments = @('-NoLogo', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass',
        '-File', (Join-Path $script:bin 'tb08-windows-agent.ps1')) + $AgentArguments
    return Start-Process -FilePath $script:powerShell -ArgumentList $arguments -Credential $Account.Credential `
        -LoadUserProfile -WorkingDirectory $script:bin `
        -RedirectStandardOutput (Join-Path $script:logs "$Label.host.out") `
        -RedirectStandardError (Join-Path $script:logs "$Label.host.err") -PassThru
}

function Stop-Tree {
    param($Process)
    if ($null -eq $Process) { return }
    & taskkill.exe /PID $Process.Id /T /F 2>$null | Out-Null
    $null = $Process.WaitForExit(15000)
}

function Wait-AsAccount {
    param(
        [Parameter(Mandatory = $true)] $Account,
        [Parameter(Mandatory = $true)][string] $Label,
        [Parameter(Mandatory = $true)][string[]] $AgentArguments,
        [int] $TimeoutSeconds = $StepTimeoutSeconds
    )
    $process = Start-AsAccount -Account $Account -Label $Label -AgentArguments $AgentArguments
    if (-not $process.WaitForExit($TimeoutSeconds * 1000)) {
        Stop-Tree -Process $process
        return 124
    }
    return $process.ExitCode
}

function Show-Log {
    param([string] $Label)
    foreach ($suffix in 'host.out', 'host.err', 'out', 'err', 'json') {
        $path = Join-Path $script:logs "$Label.$suffix"
        if (Test-Path -LiteralPath $path) {
            $text = Get-Content -LiteralPath $path -Raw
            if ($text) { Write-Host "--- $Label.$suffix"; Write-Host $text.TrimEnd() }
        }
    }
}

function Read-Json {
    param([string] $Label)
    $path = Join-Path $script:logs "$Label.json"
    if (-not (Test-Path -LiteralPath $path)) {
        Show-Log -Label $Label
        throw "esito di $Label assente"
    }
    return Get-Content -LiteralPath $path -Raw | ConvertFrom-Json
}

function Invoke-Agent {
    param(
        [Parameter(Mandatory = $true)] $Account,
        [Parameter(Mandatory = $true)][string] $Label,
        [Parameter(Mandatory = $true)][string[]] $AgentArguments
    )
    $code = Wait-AsAccount -Account $Account -Label $Label -AgentArguments ($AgentArguments + @('-Result', (Join-Path $script:logs "$Label.json")))
    if ($code -ne 0) {
        Show-Log -Label $Label
        throw "agente $Label uscito con $code"
    }
    return Read-Json -Label $Label
}

function Start-DaemonAs {
    param([Parameter(Mandatory = $true)] $Account, [Parameter(Mandatory = $true)][string] $Label, [Parameter(Mandatory = $true)][string] $LocalAppData)
    return Start-AsAccount -Account $Account -Label $Label -AgentArguments @(
        '-Action', 'run-daemon', '-Daemon', (Join-Path $script:bin 'totum-daemon.exe'), '-LocalAppData', $LocalAppData,
        '-StdOut', (Join-Path $script:logs "$Label.out"), '-StdErr', (Join-Path $script:logs "$Label.err"))
}

function Wait-Ready {
    param([Parameter(Mandatory = $true)] $Process, [Parameter(Mandatory = $true)][string] $Label)
    $err = Join-Path $script:logs "$Label.err"
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalSeconds -lt 60) {
        $text = ''
        try { if (Test-Path -LiteralPath $err) { $text = [string](Get-Content -LiteralPath $err -Raw) } } catch { $text = '' }
        if ($text -match ' pronto:') { return $true }
        if ($Process.HasExited) { break }
        Start-Sleep -Milliseconds 200
    }
    Show-Log -Label $Label
    return $false
}

# Avvio che deve essere rifiutato: uscita 1, diagnosi pertinente, nessuna prontezza.
function Assert-Refused {
    param([Parameter(Mandatory = $true)] $Account, [Parameter(Mandatory = $true)][string] $Label,
        [Parameter(Mandatory = $true)][string] $LocalAppData, [Parameter(Mandatory = $true)][string] $ExpectedPath,
        [Parameter(Mandatory = $true)][string] $Description)
    $process = Start-DaemonAs -Account $Account -Label $Label -LocalAppData $LocalAppData
    $code = 124
    if ($process.WaitForExit(30000)) { $code = $process.ExitCode } else { Stop-Tree -Process $process }
    $errPath = Join-Path $script:logs "$Label.err"
    $stderr = ''
    if (Test-Path -LiteralPath $errPath) { $stderr = Get-Content -LiteralPath $errPath -Raw }
    if (-not $stderr) { $stderr = '' }
    if (-not (Test-DaemonRefused -ExitCode $code -StdErr $stderr -ExpectedPath $ExpectedPath)) {
        Show-Log -Label $Label
        throw "${Description}: l'avvio non e' stato rifiutato come atteso (uscita $code)"
    }
}

function Remove-Everything {
    if ($null -ne $script:daemonProcess) {
        try { Stop-Tree -Process $script:daemonProcess } catch { Write-Host "arresto del daemon: $($_.Exception.Message)" }
        $script:daemonProcess = $null
    }
    foreach ($account in $script:accounts) {
        $qualified = "$env:COMPUTERNAME\$($account.Name)"
        & taskkill.exe /FI "USERNAME eq $qualified" /T /F 2>$null | Out-Null
    }
    Start-Sleep -Seconds 2
    foreach ($account in $script:accounts) {
        for ($attempt = 0; $attempt -lt 3; $attempt++) {
            Get-CimInstance -ClassName Win32_UserProfile -Filter "SID='$($account.Sid)'" -ErrorAction SilentlyContinue |
                ForEach-Object { Remove-CimInstance -InputObject $_ -ErrorAction SilentlyContinue }
            if (-not (Get-CimInstance -ClassName Win32_UserProfile -Filter "SID='$($account.Sid)'" -ErrorAction SilentlyContinue)) { break }
            Start-Sleep -Seconds 2
        }
        for ($attempt = 0; $attempt -lt 5; $attempt++) {
            try { Remove-LocalUser -SID $account.Sid -ErrorAction Stop; break } catch { Start-Sleep -Seconds 2 }
        }
        if (Get-LocalUser -SID $account.Sid -ErrorAction SilentlyContinue) {
            Write-Host "ERRORE DI PULIZIA: account $($account.Name) non rimosso" -ForegroundColor Red
            $script:cleanupFailed = $true
        }
    }
    if ($script:groupName) {
        try { Remove-LocalGroup -Name $script:groupName -ErrorAction Stop } catch {
            Write-Host "ERRORE DI PULIZIA: gruppo $($script:groupName): $($_.Exception.Message)" -ForegroundColor Red
            $script:cleanupFailed = $true
        }
    }
    if ($script:work -and (Test-Path -LiteralPath $script:work)) {
        & takeown.exe /F $script:work /R /D Y 2>$null | Out-Null
        & icacls.exe $script:work /reset /T /C /Q 2>$null | Out-Null
        Remove-Item -LiteralPath $script:work -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# ---------------------------------------------------------------------------
# Prova privilegiata.
# ---------------------------------------------------------------------------

function Invoke-T19Case {
    param($Owner, [string] $Description, [string] $Path, [string] $Principal, [string] $Rights, [string] $LocalAppData, [int] $Index)
    $label = "t19-$Index"
    $grant = Invoke-Agent -Account $Owner -Label "$label-grant" -AgentArguments @('-Action', 'grant', '-Target', $Path, '-Principal', $Principal, '-Rights', $Rights)
    if ($grant.exit -ne 0) { throw "T19 ${Description}: voce non aggiunta: $($grant.output)" }
    try {
        Assert-Refused -Account $Owner -Label "$label-refused" -LocalAppData $LocalAppData -ExpectedPath $Path -Description "T19 $Description"
    }
    finally {
        $revoke = Invoke-Agent -Account $Owner -Label "$label-revoke" -AgentArguments @('-Action', 'revoke', '-Target', $Path, '-Principal', $Principal)
        if ($revoke.exit -ne 0) { throw "T19 ${Description}: voce non rimossa: $($revoke.output)" }
    }
    $process = Start-DaemonAs -Account $Owner -Label "$label-ready" -LocalAppData $LocalAppData
    $script:daemonProcess = $process
    if (-not (Wait-Ready -Process $process -Label "$label-ready")) {
        throw "T19 ${Description}: rimossa la voce, il daemon non torna pronto: il rifiuto non e' attribuibile alla DACL"
    }
    Stop-Tree -Process $process
    $script:daemonProcess = $null
    Write-Pass "T19 ${Description}: avvio rifiutato con la voce e pronto senza"
}

function Invoke-Proof {
    $suffix = (Get-Random -Minimum 100000 -Maximum 999999).ToString()
    $nameA = "t8a$suffix"; $nameB = "t8b$suffix"; $group = "t8g$suffix"

    $script:work = Join-Path $env:SystemDrive "totum-tb08-$suffix"
    if (Test-Path -LiteralPath $script:work) { throw ($script:envMarker + "albero di lavoro gia' presente: $($script:work)") }
    $script:bin = Join-Path $script:work 'bin'
    $script:logs = Join-Path $script:work 'logs'
    $null = New-Item -ItemType Directory -Path $script:bin, $script:logs -Force
    Copy-Item -LiteralPath $Daemon -Destination (Join-Path $script:bin 'totum-daemon.exe')
    Copy-Item -LiteralPath $script:agentSource -Destination (Join-Path $script:bin 'tb08-windows-agent.ps1')
    & icacls.exe $script:work '/grant' '*S-1-5-32-545:(OI)(CI)RX' '/Q' | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'concessione della lettura dell''albero di lavoro fallita' }

    $a = New-EphemeralAccount -Name $nameA
    $b = New-EphemeralAccount -Name $nameB
    if (Get-LocalGroup -Name $group -ErrorAction SilentlyContinue) { throw ($script:envMarker + "il gruppo $group esiste gia'") }
    $null = New-LocalGroup -Name $group -Description 'Totum CI ephemeral TB-08 group'
    $script:groupName = $group
    Add-LocalGroupMember -Group $group -Member $nameB
    Write-Pass "gruppo effimero creato e registrato per la pulizia: $group, membro $nameB"

    foreach ($account in $a, $b) {
        & icacls.exe $script:logs '/grant' "$($account.Name):(OI)(CI)M" '/Q' | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "accesso ai registri per $($account.Name) non concesso" }
    }

    # Il primo avvio con -LoadUserProfile crea il profilo dell'account.
    foreach ($account in $a, $b) {
        $null = Invoke-Agent -Account $account -Label "profile-$($account.Name)" -AgentArguments @('-Action', 'manifest', '-Target', $script:bin)
        $profileInfo = Get-CimInstance -ClassName Win32_UserProfile -Filter "SID='$($account.Sid)'"
        if ($null -eq $profileInfo) { throw "profilo di $($account.Name) non creato" }
        $account.Profile = $profileInfo.LocalPath
    }
    Write-Pass "profili creati: $($a.Profile), $($b.Profile)"

    $localA = Join-Path $a.Profile 'AppData\Local'
    # La radice di stato del daemon (AD-067): `%LOCALAPPDATA%\TotumDaemon`, non
    # la cartella d'installazione dell'installer.
    $root = Join-Path $localA 'TotumDaemon'
    if (-not (Test-Path -LiteralPath $localA)) { throw "LOCALAPPDATA del primo account assente: $localA" }

    # Attraversamento e lettura per il secondo account, sulla sola cartella di
    # ciascun antenato: nessuna eredita', nessun diritto di modifica.
    foreach ($ancestor in $a.Profile, (Join-Path $a.Profile 'AppData'), $localA) {
        & icacls.exe $ancestor '/grant' "$($b.Name):(RX)" '/Q' | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "attraversamento di $ancestor non concesso" }
    }
    Write-Pass 'antenati della radice attraversabili dal secondo account'

    # --- Primo account: daemon residente ---------------------------------
    $script:daemonProcess = Start-DaemonAs -Account $a -Label 'daemon-a' -LocalAppData $localA
    if (-not (Wait-Ready -Process $script:daemonProcess -Label 'daemon-a')) { throw 'il daemon del primo account non e'' diventato pronto' }
    Write-Pass 'il daemon del primo account e'' pronto e residente'

    $before = Invoke-Agent -Account $a -Label 'manifest-before' -AgentArguments @('-Action', 'manifest', '-Target', $root)
    foreach ($name in 'config.json', 'identity.json', 'controllers.json', 'state.lock') {
        if (-not (@($before.lines) | Where-Object { $_ -like "$name *" })) { throw "oggetto atteso assente nella radice: $name" }
    }
    Write-Pass "radice creata dal daemon: $root"

    # --- T3 e T20: matrice del secondo account ----------------------------
    $ownParent = Join-Path $b.Profile 'controls\parent'
    $matrix = Invoke-Agent -Account $b -Label 'matrix' -AgentArguments @('-Action', 'matrix', '-Target', $root, '-OwnParent', $ownParent)
    $expected = @('list', 'read_config', 'read_identity', 'read_controllers', 'read_lock', 'open_lock',
        'create_file', 'rename', 'replace', 'read_acl', 'write_acl', 'rename_ancestor')
    $seen = @($matrix | ForEach-Object { $_.op })
    if (($seen -join ',') -ne ($expected -join ',')) { throw "matrice incompleta: $($seen -join ',')" }
    foreach ($entry in $matrix) {
        $violation = Get-MatrixViolation -Entry $entry
        if ($null -ne $violation) { throw "$($entry.op): $violation" }
        Write-Pass "$($entry.op): accesso negato dal sistema ($($entry.deny.type) $($entry.deny.hresult))"
    }

    # --- Secondo daemon sulla radice altrui --------------------------------
    Assert-Refused -Account $b -Label 'daemon-b' -LocalAppData $localA -ExpectedPath $root -Description 'secondo daemon'
    Write-Pass 'secondo daemon: uscita 1 con diagnosi di proprieta'' o protezioni, nessuna prontezza'

    # --- Integrita' --------------------------------------------------------
    $after = Invoke-Agent -Account $a -Label 'manifest-after' -AgentArguments @('-Action', 'manifest', '-Target', $root)
    if ((@($before.lines) -join "`n") -ne (@($after.lines) -join "`n")) {
        Write-Host "prima:`n$(@($before.lines) -join "`n")`ndopo:`n$(@($after.lines) -join "`n")"
        throw 'lo stato del primo account e'' cambiato dopo i tentativi'
    }
    if ($script:daemonProcess.HasExited) { throw 'il daemon del primo account e'' terminato durante le prove' }
    Write-Pass 'integrita'' dello stato invariata e daemon del primo account ancora vivo'
    Stop-Tree -Process $script:daemonProcess
    $script:daemonProcess = $null

    # --- T19: voci DACL aggiunte dal proprietario --------------------------
    $cases = @(
        @{ D = 'lettura concessa al secondo account sulla radice'; P = $root; W = $b.Name; R = '(R)' },
        @{ D = 'cancellazione dei figli concessa sulla radice'; P = $root; W = $b.Name; R = '(DC)' },
        @{ D = 'modifica delle protezioni concessa sulla radice'; P = $root; W = $b.Name; R = '(WDAC)' },
        @{ D = 'lettura concessa tramite un gruppo sulla radice'; P = $root; W = $group; R = '(R)' },
        @{ D = 'modifica ereditabile concessa su un antenato'; P = $localA; W = $b.Name; R = '(OI)(CI)(M)' },
        @{ D = 'modifica ereditabile concessa su un antenato tramite un gruppo'; P = $localA; W = $group; R = '(OI)(CI)(M)' }
    )
    $index = 0
    foreach ($case in $cases) {
        $index++
        Invoke-T19Case -Owner $a -Description $case.D -Path $case.P -Principal $case.W -Rights $case.R -LocalAppData $localA -Index $index
    }

    Write-Host "TB-08 e T19 superati su Windows: $($script:passed) verifiche; account $nameA, $nameB e gruppo $group rimossi alla pulizia"
}

# ---------------------------------------------------------------------------
# Ingresso.
# ---------------------------------------------------------------------------

if ($SelfTest) {
    try { Invoke-SelfTest; exit 0 }
    catch { Write-Host "FAIL: $($_.Exception.Message)" -ForegroundColor Red; exit 1 }
}

$isAdmin = $false
if ($IsWindows) {
    $identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
    $isAdmin = [System.Security.Principal.WindowsPrincipal]::new($identity).IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)
}
$refusal = Get-EnvironmentRefusal -State @{
    IsWindows = [bool]$IsWindows; TotumCi = $env:TOTUM_TB08_CI; GithubActions = $env:GITHUB_ACTIONS; Ci = $env:CI
    RunnerEnvironment = $env:RUNNER_ENVIRONMENT; IsAdministrator = $isAdmin
}
if ($null -ne $refusal) {
    Write-Host "AMBIENTE INADEGUATO: $refusal" -ForegroundColor Red
    exit 2
}
if ($env:TB08_SELFTEST_PROBE) {
    Write-Host 'PROBE: controlli d''ambiente superati, nessuna modifica eseguita'
    exit 0
}
if (-not $Daemon -or -not (Test-Path -LiteralPath $Daemon -PathType Leaf)) {
    Write-Host "uso: tb08-windows.ps1 -Daemon <percorso di totum-daemon.exe> | -SelfTest" -ForegroundColor Red
    exit 2
}

$script:cleanupFailed = $false
$exitCode = 0
try {
    Invoke-Proof
}
catch {
    $message = $_.Exception.Message
    if ($message.StartsWith($script:envMarker)) {
        Write-Host $message -ForegroundColor Red
        $exitCode = 2
    }
    else {
        Write-Host "FAIL: $message" -ForegroundColor Red
        Write-Host $_.ScriptStackTrace
        $exitCode = 1
    }
}
finally {
    Write-Host ''
    Write-Host '==> Pulizia'
    Remove-Everything
    if ($script:cleanupFailed -and $exitCode -eq 0) { $exitCode = 1 }
}
exit $exitCode
