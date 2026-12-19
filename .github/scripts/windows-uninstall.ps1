#Requires -Version 7.0
<#
.SYNOPSIS
Il disinstallatore di Totum su Windows (DA7f, AD-067): installa, prepara
l'account, avvia il daemon del pacchetto, disinstalla e controlla che ciò che
deve andare via sia andato.

.DESCRIPTION
L'installer NSIS di Totum è per l'utente corrente e il suo disinstallatore
chiama, prima di togliere i file, la forma da riga di comando della
disinstallazione dell'account (`totum-desktop.exe --uninstall`), che toglie
dalla chiave Run i valori dell'avvio al login e dall'account le preferenze e
il marketplace locale di Claude Code.

Il runner GitHub-hosted esegue come amministratore e la libreria del daemon
rifiuta il token elevato: questo harness crea un account locale effimero che
non appartiene al gruppo amministratori, installa per lui, prepara ciò che un
uso vero lascia nell'account, avvia il daemon del pacchetto installato,
disinstalla col suo token e controlla che ciò che deve andare via sia andato.
Il token effettivo viene letto prima con
GetTokenInformation(TOKEN_ELEVATION) e il SID viene confrontato con quello
dell'account creato: non si presume che il metodo di lancio riduca i
privilegi.

Il pacchetto è provato come lo usa un account vero, col suo LOCALAPPDATA. La
cartella d'installazione dell'installer, %LOCALAPPDATA%\Totum, nasce con
l'eredità del profilo e non è una radice di stato accettabile: la radice è
%LOCALAPPDATA%\TotumDaemon, una cartella sua fuori dal programma (AD-067), ed
è il daemon del pacchetto installato a crearla, avviato con il token
dell'account. Finché la radice era la cartella d'installazione stessa, il
daemon installato non partiva: questa è la prova di regressione. Dopo un uso
vero la radice contiene lo stato e il daemon è in esecuzione, e la
disinstallazione dell'account -- che il disinstallatore chiama -- deve fermarlo;
la radice attraversa la disinstallazione, perché la tolgono la procedura, per
identità e log, e chi la cancella a mano, non il disinstallatore.

Lo script rifiuta di funzionare fuori da un runner GitHub-hosted. Crea
l'account soltanto se non esiste già, lo rimuove soltanto se lo ha creato e
pulisce albero e profilo anche in caso di errore. La radice di stato ha una
DACL per il solo account di prova: la rimuove il suo proprietario, prima
dell'account, senza indebolire le ACL. Il runner effimero resta il limite di
sicurezza: un timeout del job interrompe anche la pulizia.

Con -Credential Start-Process passa da CreateProcessWithLogonW, la cui riga
di comando si ferma a 1024 caratteri: i comandi PowerShell dell'account di
prova stanno in file dell'albero di lavoro, mai codificati sulla riga di
comando.

Con -SelfTest valuta verdetti e controlli d'ambiente su dati simulati, senza
privilegi e senza modifiche.

Esce 0 se tutte le verifiche passano, 1 su una verifica fallita, 2 su uso
scorretto o ambiente inadeguato.
#>
[CmdletBinding()]
param(
    [string] $Repository = '',

    [string] $Installer = '',

    [string] $Version = '',

    [switch] $SelfTest,

    [int] $StepTimeoutSeconds = 600
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$script:exitCode = 0
$script:workRoot = ''
$script:workRootCreated = $false
$script:logDir = ''
$script:userName = ''
$script:userSid = ''
$script:credential = $null
$script:powerShell = ''
$script:savedEnvironment = $null
$script:runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$script:stateRoot = ''

# Le eccezioni d'ambiente portano questo prefisso: l'uscita e' 2, non 1.
$script:envMarker = 'AMBIENTE INADEGUATO: '

# Il limite documentato della riga di comando di CreateProcessWithLogonW,
# l'API a cui ricorre Start-Process con -Credential: oltre, in caratteri
# UTF-16, l'API fallisce con «The parameter is incorrect» e nulla parte.
$script:maxCommandLine = 1024

function Write-Phase {
    param([Parameter(Mandatory = $true)][string] $Text)
    Write-Host ''
    Write-Host "==> $Text"
}

# ---------------------------------------------------------------------------
# Verdetti puri, valutati anche dal self-test.
# ---------------------------------------------------------------------------

# Restituisce il motivo per cui il contesto non e' ammesso, o $null: lo si
# chiede prima di toccare qualunque cosa, e non dipende dal token.
function Get-ContextRefusal {
    param([Parameter(Mandatory = $true)][hashtable] $State)
    if (-not $State.IsWindows) { return 'la prova del disinstallatore richiede Windows' }
    if ($State.GithubActions -ne 'true' -and $State.Ci -ne 'true') { return 'contesto CI non dichiarato: GITHUB_ACTIONS=true o CI=true' }
    if ($State.RunnerEnvironment -ne 'github-hosted') { return "runner non dichiarato GitHub-hosted (RUNNER_ENVIRONMENT='$($State.RunnerEnvironment)')" }
    return $null
}

# Il motivo per cui l'ambiente non e' ammesso, o $null: il contesto, poi il
# token del runner, che deve essere elevato.
function Get-EnvironmentRefusal {
    param([Parameter(Mandatory = $true)][hashtable] $State)
    $refusal = Get-ContextRefusal -State $State
    if ($null -ne $refusal) { return $refusal }
    if (-not $State.Elevated) { return 'il token del runner non e'' elevato: servono privilegi di amministratore per creare e rimuovere l''account effimero' }
    return $null
}

# Il valore con cui la libreria del daemon registra `totum-daemon` nella
# chiave Run: il percorso assoluto, fra virgolette solo se ha spazi.
function ConvertTo-DaemonRunValue {
    param([Parameter(Mandatory = $true)][string] $Executable)
    if ($Executable -match '[ \t]') { return '"' + $Executable + '"' }
    return $Executable
}

# Il valore con cui l'applicazione registra se stessa: sempre fra virgolette.
function ConvertTo-AppRunValue {
    param([Parameter(Mandatory = $true)][string] $Executable)
    return '"' + $Executable + '"'
}

# La riga di comando che CreateProcessWithLogonW riceve da Start-Process con
# -Credential: il percorso dell'eseguibile fra virgolette e, dietro, gli
# argomenti separati da uno spazio e senza virgolette aggiunte.
function Get-UserCommandLine {
    param(
        [Parameter(Mandatory = $true)][string] $FilePath,
        [string[]] $Arguments = @()
    )
    $line = '"' + $FilePath.Trim() + '"'
    $joined = $Arguments -join ' '
    if ($joined) { $line += ' ' + $joined }
    return $line
}

# Il motivo per cui la riga di comando non puo' essere avviata con le
# credenziali dell'account di prova, o $null.
function Get-CommandLineRefusal {
    param([Parameter(Mandatory = $true)][string] $CommandLine)
    if ($CommandLine.Length -gt $script:maxCommandLine) {
        return "la riga di comando ha $($CommandLine.Length) caratteri e CreateProcessWithLogonW ne ammette ${script:maxCommandLine}: il testo di un comando va in un file, non sulla riga di comando"
    }
    return $null
}

# Ciò che resta dopo la disinstallazione, o $null se non resta nulla.
# `Observation` porta ciò che è stato letto dal sistema.
function Get-UninstallViolation {
    param([Parameter(Mandatory = $true)] $Observation)
    if ($Observation.InstallDirectory) { return "la cartella d'installazione e' ancora lì" }
    if ($Observation.DaemonRunning) { return 'il daemon del pacchetto e'' ancora in esecuzione: la disinstallazione dell''account non l''ha fermato' }
    if ($Observation.Settings) { return 'le preferenze dell''applicazione sono ancora lì: la disinstallazione dell''account non e'' corsa fino in fondo' }
    if ($Observation.Marketplace) { return 'la cartella locale del marketplace e'' ancora lì' }
    foreach ($name in $Observation.RunValues) { return "il valore '$name' della chiave Run e'' ancora lì" }
    return $null
}

# Se un percorso è una cartella data o sta dentro di essa, senza distinzione
# fra maiuscole e minuscole: la radice di stato non deve stare nel programma.
function Test-PathInside {
    param([Parameter(Mandatory = $true)][string] $Path, [Parameter(Mandatory = $true)][string] $Directory)
    $prefix = $Directory.TrimEnd('\') + '\'
    return ($Path -ieq $Directory.TrimEnd('\')) -or $Path.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase)
}

# I processi `totum-daemon.exe` la cui immagine è l'eseguibile dato.
function Get-DaemonProcesses {
    param([Parameter(Mandatory = $true)][string] $Executable)
    # Non leggere CommandLine: può contenere dati dell'account.
    return @(Get-CimInstance -ClassName Win32_Process -Filter "Name='totum-daemon.exe'" -Property ProcessId, ExecutablePath -OperationTimeoutSec 10 -ErrorAction SilentlyContinue |
        Where-Object { $_.ExecutablePath -and ($_.ExecutablePath -ieq $Executable) })
}

function Stop-ProcessTree {
    param([Parameter(Mandatory = $true)][int] $ProcessId)
    & taskkill.exe /PID $ProcessId /T /F 2>$null | Out-Null
    Write-Host "taskkill: pid=$ProcessId uscita=$LASTEXITCODE"
}

function Show-ProcessTree {
    param([Parameter(Mandatory = $true)][int] $ProcessId)
    # Non leggere CommandLine o l'ambiente: possono contenere credenziali.
    $root = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
    if ($root) {
        Write-Host "processo: pid=$($root.Id) nome=$($root.ProcessName) cpu=$($root.CPU) handles=$($root.HandleCount)"
    }
    if ($IsWindows) {
        $snapshot = @(Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, Name -OperationTimeoutSec 10)
        $pending = [System.Collections.Generic.Queue[int]]::new()
        $seen = [System.Collections.Generic.HashSet[int]]::new()
        $pending.Enqueue($ProcessId)
        while ($pending.Count -gt 0) {
            $parent = $pending.Dequeue()
            if (-not $seen.Add($parent)) { continue }
            foreach ($child in $snapshot | Where-Object { $_.ParentProcessId -eq $parent }) {
                Write-Host "figlio: pid=$($child.ProcessId) padre=$parent nome=$($child.Name)"
                $pending.Enqueue([int]$child.ProcessId)
            }
        }
    }
}

function Show-Output {
    param([Parameter(Mandatory = $true)] $Result)
    foreach ($path in @($Result.StdOut, $Result.StdErr)) {
        if ($path -and (Test-Path -LiteralPath $path)) {
            $text = Get-Content -LiteralPath $path -Raw
            if ($text) { Write-Host $text.TrimEnd() }
        }
    }
}

function Wait-CapturedProcess {
    param(
        [Parameter(Mandatory = $true)] $Process,
        [Parameter(Mandatory = $true)][string] $Label,
        [Parameter(Mandatory = $true)][string] $StdOut,
        [Parameter(Mandatory = $true)][string] $StdErr,
        [Parameter(Mandatory = $true)][int] $TimeoutSeconds
    )
    $result = [pscustomobject]@{ ExitCode = $null; StdOut = $StdOut; StdErr = $StdErr }
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    Write-Host "avvio: $Label pid=$($Process.Id) limite=${TimeoutSeconds}s"
    while (-not $Process.WaitForExit(1000)) {
        if ($clock.Elapsed.TotalSeconds -ge $TimeoutSeconds) {
            try { Show-ProcessTree -ProcessId $Process.Id }
            catch { Write-Host "diagnostica processi non disponibile: $($_.Exception.Message)" }
            try { Stop-ProcessTree -ProcessId $Process.Id }
            catch { Write-Host "terminazione fallita: $($_.Exception.Message)" }
            finally {
                $terminated = $Process.WaitForExit(10000)
                Write-Host "termine dopo timeout: pid=$($Process.Id) terminato=$terminated"
                Show-Output -Result $result
            }
            throw "timeout di $TimeoutSeconds secondi per $Label"
        }
    }
    $result.ExitCode = $Process.ExitCode
    return $result
}

# Il processo corrente con l'ambiente dell'account di prova: `Environment`
# sostituisce le variabili date per la durata del lancio, poi le ripristina.
function Set-ProcessEnvironment {
    param([hashtable] $Environment = @{}, [switch] $Restore)
    if (-not $Restore) {
        $script:savedEnvironment = @{}
        foreach ($name in $Environment.Keys) {
            $script:savedEnvironment[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
            [Environment]::SetEnvironmentVariable($name, $Environment[$name], 'Process')
        }
        return
    }
    if ($null -eq $script:savedEnvironment) { return }
    foreach ($name in $script:savedEnvironment.Keys) {
        [Environment]::SetEnvironmentVariable($name, $script:savedEnvironment[$name], 'Process')
    }
    $script:savedEnvironment = $null
}

# Esegue un programma come l'account di prova e ne attende l'uscita. Le
# variabili in `Environment` valgono per quel processo: l'ambiente che un
# lancio con credenziali eredita e' quello del chiamante, non dell'account.
# La riga di comando e' controllata prima: oltre il limite di
# CreateProcessWithLogonW l'errore di Win32 non dice quale limite sia stato
# superato.
function Invoke-AsUser {
    param(
        [Parameter(Mandatory = $true)][string] $Label,
        [Parameter(Mandatory = $true)][string] $FilePath,
        [string[]] $Arguments = @(),
        [hashtable] $Environment = @{},
        [int] $TimeoutSeconds = 600
    )
    $refusal = Get-CommandLineRefusal -CommandLine (Get-UserCommandLine -FilePath $FilePath -Arguments $Arguments)
    if ($null -ne $refusal) { throw $refusal }
    $stdout = Join-Path $script:logDir "$Label.out"
    $stderr = Join-Path $script:logDir "$Label.err"
    Set-ProcessEnvironment -Environment $Environment
    try {
        $process = Start-Process -FilePath $FilePath -ArgumentList $Arguments -Credential $script:credential -LoadUserProfile -WorkingDirectory $script:workRoot -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru
        return Wait-CapturedProcess -Process $process -Label $Label -StdOut $stdout -StdErr $stderr -TimeoutSeconds $TimeoutSeconds
    }
    finally {
        Set-ProcessEnvironment -Restore
    }
}

# Esegue un comando PowerShell come l'account di prova. Il testo va in un
# file dell'albero di lavoro, che l'account riceve ereditando l'accesso
# concesso alla radice, e non sulla riga di comando, nemmeno codificato con
# `-EncodedCommand`: in UTF-16 e in base 64 il testo diventa piu' del
# doppio, e il comando che prepara l'account era a quasi tre volte il limite
# di CreateProcessWithLogonW.
function Invoke-AsUserScript {
    param(
        [Parameter(Mandatory = $true)][string] $Label,
        [Parameter(Mandatory = $true)][string] $Script,
        [hashtable] $Environment = @{},
        [int] $TimeoutSeconds = 120
    )
    $file = Join-Path $script:workRoot "$Label.ps1"
    Set-Content -LiteralPath $file -Value $Script -Encoding utf8BOM
    $result = Invoke-AsUser -Label $Label -FilePath $script:powerShell -Arguments @(
        '-NoLogo', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $file
    ) -Environment $Environment -TimeoutSeconds $TimeoutSeconds
    Show-Output -Result $result
    return $result
}

# Avvia un programma come l'account di prova e non ne attende l'uscita: per
# il daemon residente, che deve essere pronto prima di proseguire.
function Start-AsUser {
    param(
        [Parameter(Mandatory = $true)][string] $Label,
        [Parameter(Mandatory = $true)][string] $FilePath,
        [string[]] $Arguments = @(),
        [hashtable] $Environment = @{}
    )
    $stdout = Join-Path $script:logDir "$Label.out"
    $stderr = Join-Path $script:logDir "$Label.err"
    Set-ProcessEnvironment -Environment $Environment
    try {
        $process = Start-Process -FilePath $FilePath -ArgumentList $Arguments -Credential $script:credential -LoadUserProfile -WorkingDirectory $script:workRoot -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru
        return [pscustomobject]@{ Process = $process; StdOut = $stdout; StdErr = $stderr }
    }
    finally {
        Set-ProcessEnvironment -Restore
    }
}

# Attende che il daemon scriva la riga di prontezza -- completa, fino alla
# fine della riga -- e restituisce la radice che annuncia. Se esce prima, o
# non è pronto entro il limite, mostra i suoi output, lo termina e fallisce.
function Wait-DaemonReady {
    param(
        [Parameter(Mandatory = $true)] $Started,
        [Parameter(Mandatory = $true)][string] $Label,
        [int] $TimeoutSeconds = 60
    )
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $text = ''
    while ($clock.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $text = ''
        try { if (Test-Path -LiteralPath $Started.StdErr) { $text = [string](Get-Content -LiteralPath $Started.StdErr -Raw) } } catch { $text = '' }
        if ($text -match ' pronto:[^\r\n]*\r?\n') { break }
        if ($Started.Process.HasExited) { break }
        Start-Sleep -Milliseconds 250
    }
    if ($text -notmatch ' pronto:[^\r\n]*\r?\n') {
        Show-Output -Result $Started
        if (-not $Started.Process.HasExited) { Stop-ProcessTree -ProcessId $Started.Process.Id }
        throw "il daemon del pacchetto installato non e' diventato pronto entro $TimeoutSeconds secondi"
    }
    if ($text -notmatch 'radice di stato ([^;\r\n]+);') {
        Show-Output -Result $Started
        Stop-ProcessTree -ProcessId $Started.Process.Id
        throw 'la prontezza del daemon non nomina la radice di stato'
    }
    Write-Host "radice annunciata dal daemon: $($Matches[1])"
    return $Matches[1]
}

# Il valore di una riga `Testo` che comincia con `Prefisso`, o $null.
function Read-LineValue {
    param([string] $Text, [Parameter(Mandatory = $true)][string] $Prefix)
    foreach ($line in ($Text -split '\r?\n')) {
        if ($line.StartsWith($Prefix, [System.StringComparison]::Ordinal)) { return $line.Substring($Prefix.Length) }
    }
    return $null
}

# La radice di stato letta dall'account di prova, l'unico con accesso -- la
# sua DACL è per il solo proprietario: `Root` dice se la cartella c'è,
# `Config` se contiene `config.json`. Due letture vere, da un confronto a
# `True`/`False`: una riga che manca non vale come un'assenza.
function Get-StateObservation {
    param([Parameter(Mandatory = $true)][string] $Label)
    $literal = $script:stateRoot.Replace("'", "''")
    $probe = @"
`$root = '$literal'
Write-Output ('State root: ' + (Test-Path -LiteralPath `$root -PathType Container))
Write-Output ('State config: ' + (Test-Path -LiteralPath (Join-Path `$root 'config.json') -PathType Leaf))
"@
    $result = Invoke-AsUserScript -Label $Label -Script $probe
    if ($result.ExitCode -ne 0) { throw "la lettura della radice di stato e' uscita con $($result.ExitCode)" }
    $text = if (Test-Path -LiteralPath $result.StdOut) { [string](Get-Content -LiteralPath $result.StdOut -Raw) } else { '' }
    $root = Read-LineValue -Text $text -Prefix 'State root: '
    $config = Read-LineValue -Text $text -Prefix 'State config: '
    if ($null -eq $root -or $null -eq $config) { throw "la lettura della radice di stato non ha risposto: $($result.StdOut)" }
    foreach ($value in @($root, $config)) {
        if ($value -ne 'True' -and $value -ne 'False') { throw "lettura della radice di stato inattesa: '$value'" }
    }
    return [pscustomobject]@{ Root = ($root -eq 'True'); Config = ($config -eq 'True') }
}

function Reset-TreeAttributes {
    param([Parameter(Mandatory = $true)][string] $Path)
    Get-ChildItem -LiteralPath $Path -Recurse -Force -ErrorAction SilentlyContinue |
        ForEach-Object { $_.Attributes = [System.IO.FileAttributes]::Normal }
}

function Remove-Tree {
    param([Parameter(Mandatory = $true)][string] $Path)
    if (-not (Test-Path -LiteralPath $Path)) { return }
    for ($attempt = 0; $attempt -lt 5; $attempt++) {
        try {
            Reset-TreeAttributes -Path $Path
            Remove-Item -LiteralPath $Path -Recurse -Force -ErrorAction Stop
            return
        }
        catch {
            Start-Sleep -Seconds 2
        }
    }
    if (Test-Path -LiteralPath $Path) {
        throw "impossibile rimuovere $Path"
    }
}

# La radice di stato ha una DACL per il solo account di prova: l'amministratore
# del runner non la rimuove. La toglie il suo proprietario, con i suoi processi
# già terminati, PRIMA di cancellare l'account e senza indebolire le ACL. La
# presenza la decide il proprietario, che è l'unico che la può leggere.
function Remove-StateRootAsUser {
    if (-not $script:userName -or -not $script:credential -or -not $script:stateRoot) { return }
    $qualified = "$env:COMPUTERNAME\$($script:userName)"
    & taskkill.exe /FI "USERNAME eq $qualified" /T /F 2>$null | Out-Null
    Write-Host "arresto processi dell'account effimero: uscita=$LASTEXITCODE"
    Start-Sleep -Seconds 2
    $literal = $script:stateRoot.Replace("'", "''")
    $cleanup = @"
`$ErrorActionPreference = 'Stop'
if (Test-Path -LiteralPath '$literal') {
    Remove-Item -LiteralPath '$literal' -Recurse -Force
}
if (Test-Path -LiteralPath '$literal') { throw 'radice di stato non rimossa' }
"@
    $result = Invoke-AsUserScript -Label 'cleanup-state' -Script $cleanup
    if ($result.ExitCode -ne 0) { throw "rimozione della radice di stato con l'account di prova fallita: $($result.ExitCode)" }
    Write-Host "radice di stato rimossa dal suo proprietario, se c'era: $($script:stateRoot)"
}

function Remove-EphemeralAccount {
    if (-not $script:userName) { return }
    $qualified = "$env:COMPUTERNAME\$($script:userName)"
    for ($attempt = 0; $attempt -lt 2; $attempt++) {
        & taskkill.exe /FI "USERNAME eq $qualified" /T /F 2>$null | Out-Null
        Start-Sleep -Seconds 2
    }
    if ($script:userSid) {
        for ($attempt = 0; $attempt -lt 3; $attempt++) {
            Get-CimInstance -ClassName Win32_UserProfile -Filter "SID='$($script:userSid)'" -ErrorAction SilentlyContinue |
                ForEach-Object { Remove-CimInstance -InputObject $_ -ErrorAction SilentlyContinue }
            Start-Sleep -Seconds 2
        }
    }
    for ($attempt = 0; $attempt -lt 5; $attempt++) {
        try {
            Remove-LocalUser -Name $script:userName -ErrorAction Stop
            break
        }
        catch {
            Start-Sleep -Seconds 2
        }
    }
    if (Get-LocalUser -Name $script:userName -ErrorAction SilentlyContinue) {
        throw "l'account effimero $($script:userName) non e' stato rimosso"
    }
    $profile = "$env:SystemDrive\Users\$($script:userName)"
    Remove-Tree -Path $profile
}

# ---------------------------------------------------------------------------
# Self-test.
# ---------------------------------------------------------------------------

function Invoke-SelfTest {
    $good = @{ IsWindows = $true; GithubActions = 'true'; Ci = ''; RunnerEnvironment = 'github-hosted'; Elevated = $true }
    if ($null -ne (Get-EnvironmentRefusal -State $good)) { throw 'self-test: ambiente valido rifiutato' }
    foreach ($case in @(
            @{ IsWindows = $false }, @{ GithubActions = ''; Ci = '' },
            @{ RunnerEnvironment = 'self-hosted' }, @{ Elevated = $false })) {
        $state = $good.Clone()
        foreach ($key in $case.Keys) { $state[$key] = $case[$key] }
        if ($null -eq (Get-EnvironmentRefusal -State $state)) { throw "self-test: ambiente inadeguato accettato ($($case.Keys -join ','))" }
    }
    Write-Host 'PASS: controlli d''ambiente'

    $clean = @{ InstallDirectory = $false; DaemonRunning = $false; Settings = $false; Marketplace = $false; RunValues = @() }
    if ($null -ne (Get-UninstallViolation -Observation $clean)) { throw 'self-test: disinstallazione pulita rifiutata' }
    foreach ($case in @(
            @{ InstallDirectory = $true }, @{ DaemonRunning = $true }, @{ Settings = $true }, @{ Marketplace = $true },
            @{ RunValues = @('app.homun.totum.daemon') }, @{ RunValues = @('Totum', 'app.homun.totum.daemon') })) {
        $observation = $clean.Clone()
        foreach ($key in $case.Keys) { $observation[$key] = $case[$key] }
        $reason = Get-UninstallViolation -Observation $observation
        if ($null -eq $reason) { throw "self-test: un residuo non e' stato segnalato ($($case.Keys -join ','))" }
    }
    Write-Host 'PASS: residui dopo la disinstallazione'

    $program = 'C:\Users\u\AppData\Local\Totum'
    if (-not (Test-PathInside -Path $program -Directory $program)) { throw 'self-test: il programma non sta in se stesso' }
    if (-not (Test-PathInside -Path 'C:\Users\u\AppData\Local\Totum\state\config.json' -Directory $program)) { throw 'self-test: uno stato nel programma non e'' stato visto' }
    if (-not (Test-PathInside -Path 'c:\users\u\appdata\local\totum\config.json' -Directory $program)) { throw 'self-test: il confronto non ignora le maiuscole' }
    if (Test-PathInside -Path 'C:\Users\u\AppData\Local\TotumDaemon' -Directory $program) { throw 'self-test: la radice di stato scambiata per il programma' }
    if (Test-PathInside -Path 'C:\Users\u\AppData\Local\TotumDaemon\config.json' -Directory $program) { throw 'self-test: lo stato della radice scambiato per il programma' }
    if (Test-PathInside -Path 'C:\Users\u\AppData\Local\com.homun.totum' -Directory $program) { throw 'self-test: i dati dell''applicazione scambiati per il programma' }
    if (Test-PathInside -Path 'C:\Totum' -Directory $program) { throw 'self-test: una cartella omonima altrove scambiata per il programma' }
    Write-Host 'PASS: la radice di stato sta fuori dal programma'

    if ((ConvertTo-DaemonRunValue -Executable 'C:\Users\u\AppData\Local\Totum\totum-daemon.exe') -ne 'C:\Users\u\AppData\Local\Totum\totum-daemon.exe') { throw 'self-test: valore Run del daemon senza spazi' }
    if ((ConvertTo-DaemonRunValue -Executable 'C:\Program Files\Totum\totum-daemon.exe') -ne '"C:\Program Files\Totum\totum-daemon.exe"') { throw 'self-test: valore Run del daemon con spazi' }
    if ((ConvertTo-AppRunValue -Executable 'C:\Users\u\Totum\totum-desktop.exe') -ne '"C:\Users\u\Totum\totum-desktop.exe"') { throw 'self-test: valore Run dell''applicazione' }
    Write-Host 'PASS: valori della chiave Run'

    $shell = 'C:\Program Files\PowerShell\7\pwsh.exe'
    $common = @('-NoLogo', '-NoProfile', '-ExecutionPolicy', 'Bypass')
    $line = Get-UserCommandLine -FilePath $shell -Arguments ($common + @('-File', 'C:\totum-uninstall-1\prepare.ps1'))
    $expected = '"C:\Program Files\PowerShell\7\pwsh.exe" -NoLogo -NoProfile -ExecutionPolicy Bypass -File C:\totum-uninstall-1\prepare.ps1'
    if ($line -ne $expected) { throw "self-test: riga di comando con credenziali ($line)" }
    if ((Get-UserCommandLine -FilePath ' C:\Totum\uninstall.exe ') -ne '"C:\Totum\uninstall.exe"') { throw 'self-test: riga di comando senza argomenti' }
    # Fino all'ultimo carattere ammesso la riga passa, un carattere oltre no.
    foreach ($accepted in @(('x' * $script:maxCommandLine), ('x' * ($script:maxCommandLine - 1)), $line)) {
        if ($null -ne (Get-CommandLineRefusal -CommandLine $accepted)) { throw 'self-test: riga di comando entro il limite rifiutata' }
    }
    # Il primo run ha messo sulla riga di comando il comando codificato:
    # settecento caratteri di testo bastano a superare il limite.
    $encoded = [Convert]::ToBase64String([System.Text.Encoding]::Unicode.GetBytes("`$x = 1`n" + ('#' * 700)))
    $refused = Get-UserCommandLine -FilePath $shell -Arguments ($common + @('-EncodedCommand', $encoded))
    if ($null -eq (Get-CommandLineRefusal -CommandLine $refused)) { throw 'self-test: comando codificato oltre il limite accettato' }
    if ($null -eq (Get-CommandLineRefusal -CommandLine ('x' * ($script:maxCommandLine + 1)))) { throw 'self-test: riga di comando oltre il limite accettata' }
    Write-Host 'PASS: riga di comando con le credenziali'
}

# ---------------------------------------------------------------------------
# La prova.
# ---------------------------------------------------------------------------

try {
    if ($SelfTest) {
        Invoke-SelfTest
        exit 0
    }

    Write-Phase 'Controlli d''ambiente'
    $state = @{
        IsWindows = $IsWindows
        GithubActions = $env:GITHUB_ACTIONS
        Ci = $env:CI
        RunnerEnvironment = $env:RUNNER_ENVIRONMENT
        Elevated = $false
    }
    $refusal = Get-ContextRefusal -State $state
    if ($null -ne $refusal) { throw "$($script:envMarker)$refusal" }
    if (-not $env:GITHUB_RUN_ID) { throw "$($script:envMarker)manca un identificativo di esecuzione GitHub" }
    if (-not $Repository -or -not (Test-Path -LiteralPath $Repository -PathType Container)) { throw "$($script:envMarker)manca il checkout (-Repository)" }
    if (-not $Installer -or -not (Test-Path -LiteralPath $Installer -PathType Leaf)) { throw "$($script:envMarker)manca l'installer (-Installer)" }
    if (-not $Version) { throw "$($script:envMarker)manca la versione (-Version)" }
    $probe = Join-Path $PSScriptRoot 'windows-token-probe.ps1'
    if (-not (Test-Path -LiteralPath $probe -PathType Leaf)) { throw "$($script:envMarker)sonda del token non trovata: $probe" }
    $script:powerShell = (Get-Process -Id $PID).Path

    # L'elevazione non si presume: la legge la sonda, ed e' il primo controllo
    # che la prova fa sul token con cui gira.
    & $script:powerShell -NoLogo -NoProfile -ExecutionPolicy Bypass -File $probe -Expect 1
    if ($LASTEXITCODE -ne 0) { throw "$($script:envMarker)il runner non esegue con un token elevato" }

    Write-Phase 'Albero di lavoro'
    $suffixParts = @($env:GITHUB_RUN_ID)
    if ($env:GITHUB_RUN_ATTEMPT) { $suffixParts += $env:GITHUB_RUN_ATTEMPT }
    $script:workRoot = [System.IO.Path]::GetFullPath("$env:SystemDrive\totum-uninstall-" + ($suffixParts -join '-'))
    if (-not $script:workRoot.StartsWith($env:SystemDrive + '\', [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "$($script:envMarker)l'albero di lavoro deve stare sul volume di sistema"
    }
    if (Test-Path -LiteralPath $script:workRoot) {
        throw "$($script:envMarker)l'albero di lavoro esiste gia' e non viene riusato: $($script:workRoot)"
    }
    $script:workRootCreated = $true
    New-Item -ItemType Directory -Path $script:workRoot | Out-Null
    $script:logDir = Join-Path $script:workRoot 'logs'
    New-Item -ItemType Directory -Path $script:logDir | Out-Null

    # L'installer copiato nell'albero di prova, col suo nome -- quello che ha
    # il manifest con cui l'ha costruito Tauri --: l'account effimero non ha
    # accesso al checkout del runner.
    $setup = Join-Path $script:workRoot (Split-Path -Leaf $Installer)
    Copy-Item -LiteralPath $Installer -Destination $setup

    Write-Phase 'Account effimero non amministratore'
    $digits = $env:GITHUB_RUN_ID -replace '[^0-9]', ''
    $name = 'tu' + $digits + (Get-Random -Minimum 1000 -Maximum 9999).ToString()
    if ($name.Length -gt 20) { $name = $name.Substring(0, 20) }
    if (Get-LocalUser -Name $name -ErrorAction SilentlyContinue) {
        throw "$($script:envMarker)l'account $name esiste gia' e non viene toccato"
    }
    $password = [Guid]::NewGuid().ToString('N') + '!Aa1'
    $secure = ConvertTo-SecureString -String $password -AsPlainText -Force
    $account = New-LocalUser -Name $name -Password $secure -PasswordNeverExpires -AccountNeverExpires -Description 'Totum CI ephemeral uninstaller user'
    $script:userName = $name
    $script:userSid = $account.SID.Value
    $users = Get-LocalGroup -SID 'S-1-5-32-545'
    $members = @(Get-LocalGroupMember -Group $users -ErrorAction SilentlyContinue)
    if (-not ($members | Where-Object { $_.SID.Value -eq $script:userSid })) {
        Add-LocalGroupMember -Group $users -Member $name
    }
    $script:credential = [System.Management.Automation.PSCredential]::new("$env:COMPUTERNAME\$name", $secure)
    Write-Host "account creato: $name (SID $($script:userSid)), non amministratore"

    Write-Phase 'Accesso dell''account all''albero di prova'
    & icacls.exe $script:workRoot '/grant' "${name}:(OI)(CI)M" '/T' '/Q' | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "concessione dell'accesso all'albero di prova fallita" }

    Write-Phase 'Token effettivo dell''account di prova'
    $result = Invoke-AsUser -Label 'token-probe' -FilePath $script:powerShell -Arguments @(
        '-NoLogo', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $probe,
        '-Expect', '0', '-ExpectedSid', $script:userSid,
        '-WriteCheckPath', $script:workRoot
    ) -TimeoutSeconds 120
    Show-Output -Result $result
    if ($result.ExitCode -ne 0) { throw 'il token dell''account di prova non e'' non elevato o non corrisponde al SID creato' }

    Write-Phase 'Profilo dell''account'
    # Il profilo nasce al primo accesso: la cartella di lavoro dell'account e'
    # quella che un uso vero ha.
    $profile = $null
    for ($attempt = 0; $attempt -lt 10 -and -not $profile; $attempt++) {
        $found = Get-CimInstance -ClassName Win32_UserProfile -Filter "SID='$($script:userSid)'" -ErrorAction SilentlyContinue |
            Where-Object { $_.Loaded -and $_.LocalPath } | Select-Object -First 1
        if ($found) { $profile = $found.LocalPath }
        else { Start-Sleep -Seconds 2 }
    }
    if (-not $profile) { $profile = "$env:SystemDrive\Users\$name" }
    if (-not (Test-Path -LiteralPath $profile -PathType Container)) { throw "il profilo dell'account di prova non e' nato: $profile" }
    # L'ambiente della sessione dell'account: e' quello che i suoi processi
    # ereditano da qui, con l'ambiente del runner.
    $environment = @{
        USERPROFILE = $profile
        LOCALAPPDATA = (Join-Path $profile 'AppData\Local')
        APPDATA = (Join-Path $profile 'AppData\Roaming')
        TEMP = (Join-Path $profile 'AppData\Local\Temp')
        TMP = (Join-Path $profile 'AppData\Local\Temp')
    }
    foreach ($folder in @($environment.LOCALAPPDATA, $environment.APPDATA, $environment.TEMP)) {
        if (-not (Test-Path -LiteralPath $folder)) { New-Item -ItemType Directory -Path $folder -Force | Out-Null }
    }
    Write-Host "profilo: $profile"

    Write-Phase 'Installazione silenziosa come l''account di prova'
    $result = Invoke-AsUser -Label 'install' -FilePath $setup -Arguments @('/S') -Environment $environment -TimeoutSeconds $StepTimeoutSeconds
    Show-Output -Result $result
    if ($result.ExitCode -ne 0) { throw "l'installer e' uscito con $($result.ExitCode)" }
    $installDir = Join-Path $environment.LOCALAPPDATA 'Totum'
    if (-not (Test-Path -LiteralPath (Join-Path $installDir 'uninstall.exe'))) { throw "l'installazione silenziosa non ha lasciato nulla in $installDir" }
    # La radice di stato del daemon (AD-067): una cartella sua accanto al
    # programma, che l'installer non tocca -- su un account nuovo non esiste
    # ancora -- e il disinstallatore non conosce.
    $script:stateRoot = Join-Path $environment.LOCALAPPDATA 'TotumDaemon'
    if (Test-PathInside -Path $script:stateRoot -Directory $installDir) { throw "la radice di stato $($script:stateRoot) sta nella cartella d'installazione" }
    if (Test-Path -LiteralPath $script:stateRoot) { throw "la radice di stato esiste gia' dopo la sola installazione: l'installer l'ha toccata ($($script:stateRoot))" }

    Write-Phase 'Controllo dei file installati'
    Push-Location (Join-Path $Repository 'apps\desktop')
    try {
        & node scripts/check-package.mjs --installdir $installDir
        if ($LASTEXITCODE -ne 0) { throw 'check-package.mjs failed' }
    }
    finally {
        Pop-Location
    }
    $reported = & (Join-Path $installDir 'totum.exe') --version
    if ($reported -ne "totum $Version") { throw "totum.exe --version printed '$reported'" }

    Write-Phase 'Ciò che un uso vero lascia nell''account'
    # I valori dell'avvio al login di DA5 nella chiave Run dell'account, nella
    # forma esatta in cui li scrive Totum, e le cartelle che la disinstallazione
    # toglie: le preferenze e il marketplace locale di Claude Code. La chiave
    # nasce qui se il profilo non l'ha: in un uso vero la crea Totum.
    $appExe = Join-Path $installDir 'totum-desktop.exe'
    $daemonExe = Join-Path $installDir 'totum-daemon.exe'
    $roaming = $environment.APPDATA
    $daemonValue = ConvertTo-DaemonRunValue -Executable $daemonExe
    $appValue = ConvertTo-AppRunValue -Executable $appExe
    $prepare = @"
`$ErrorActionPreference = 'Stop'
`$key = '$($script:runKey)'
if (-not (Test-Path -Path `$key)) { New-Item -Path `$key -Force | Out-Null }
New-ItemProperty -Path `$key -Name 'app.homun.totum.daemon' -PropertyType String -Value '$daemonValue' -Force | Out-Null
New-ItemProperty -Path `$key -Name 'Totum' -PropertyType String -Value '$appValue' -Force | Out-Null
`$data = '$roaming\com.homun.totum'
foreach (`$file in @('settings.json', 'claude-marketplace\.claude-plugin\marketplace.json', 'claude-marketplace\totum\.claude-plugin\plugin.json', 'claude-marketplace\totum\hooks\hooks.json', 'claude-marketplace\totum\bin\totum-claude-hook', 'claude-marketplace\totum\totum-hook.socket')) {
    `$path = Join-Path `$data `$file
    New-Item -ItemType Directory -Path (Split-Path -Parent `$path) -Force | Out-Null
    Set-Content -LiteralPath `$path -Value 'x' -NoNewline
}
`$item = Get-ItemProperty -Path `$key
Write-Output ('Run: Totum=' + `$item.'Totum' + ' daemon=' + `$item.'app.homun.totum.daemon')
"@
    $result = Invoke-AsUserScript -Label 'prepare' -Script $prepare -Environment $environment
    if ($result.ExitCode -ne 0) { throw "la preparazione dell'account e' uscita con $($result.ExitCode)" }
    $settings = Join-Path $roaming 'com.homun.totum\settings.json'
    $marketplace = Join-Path $roaming 'com.homun.totum\claude-marketplace'
    if (-not (Test-Path -LiteralPath $settings) -or -not (Test-Path -LiteralPath $marketplace)) { throw 'la preparazione dell''account non ha scritto le cartelle dell''applicazione' }

    Write-Phase 'Il daemon del pacchetto installato'
    # La prova di regressione di AD-067: accanto alla cartella d'installazione
    # -- che l'installer ha creato con l'eredità del profilo, e che non è una
    # radice di stato accettabile -- il daemon del pacchetto parte col
    # LOCALAPPDATA vero dell'account, crea la radice di stato nella cartella sua
    # e non scrive nulla nel programma. Resta in esecuzione, come in un uso
    # vero, fino alla disinstallazione.
    $started = Start-AsUser -Label 'daemon' -FilePath $daemonExe -Environment $environment
    $announced = Wait-DaemonReady -Started $started -Label 'daemon'
    if ($announced -ine $script:stateRoot) {
        Stop-ProcessTree -ProcessId $started.Process.Id
        throw "il daemon del pacchetto ha annunciato la radice '$announced' invece di '$($script:stateRoot)'"
    }
    $state = Get-StateObservation -Label 'state-running'
    if (-not $state.Root -or -not $state.Config) {
        Stop-ProcessTree -ProcessId $started.Process.Id
        throw "la radice di stato annunciata non contiene config.json: $($script:stateRoot)"
    }
    # Il controllo positivo di ciò che la verifica finale leggerà: il daemon
    # in esecuzione è osservabile dalla sua immagine.
    $deadline = (Get-Date).AddSeconds(30)
    while ((@(Get-DaemonProcesses -Executable $daemonExe).Count -lt 1) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
    if (@(Get-DaemonProcesses -Executable $daemonExe).Count -lt 1) {
        Stop-ProcessTree -ProcessId $started.Process.Id
        throw 'il daemon in esecuzione non e'' stato osservato dalla sua immagine'
    }
    Write-Host "il daemon del pacchetto e' pronto e residente, con la radice in $($script:stateRoot)"
    Push-Location (Join-Path $Repository 'apps\desktop')
    try {
        & node scripts/check-package.mjs --installdir $installDir
        if ($LASTEXITCODE -ne 0) { throw 'il daemon ha lasciato qualcosa nella cartella d''installazione' }
    }
    finally {
        Pop-Location
    }

    Write-Phase 'Disinstallazione silenziosa come l''account di prova'
    # Con l'ambiente vero dell'account: la cartella d'installazione è quella
    # dell'installer, la radice di stato c'è con lo stato di un uso vero e il
    # daemon è in esecuzione. La disinstallazione dell'account che l'hook
    # chiama deve fermarlo; il disinstallatore toglie il programma.
    $result = Invoke-AsUser -Label 'uninstall' -FilePath (Join-Path $installDir 'uninstall.exe') -Arguments @('/S') -Environment $environment -TimeoutSeconds 120
    Show-Output -Result $result
    if ($result.ExitCode -ne 0) { throw "il disinstallatore e' uscito con $($result.ExitCode)" }
    # Il disinstallatore di NSIS si copia in una cartella temporanea e prosegue
    # dopo l'uscita del processo avviato: si aspetta che la cartella sparisca e
    # che il daemon, fermato dalla disinstallazione dell'account, termini.
    $deadline = (Get-Date).AddSeconds(180)
    while (((Test-Path -LiteralPath $installDir) -or (@(Get-DaemonProcesses -Executable $daemonExe).Count -gt 0)) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }

    Write-Phase 'Verifiche'
    $verify = @"
`$key = '$($script:runKey)'
`$names = @('Totum', 'app.homun.totum.daemon')
`$present = @()
`$item = Get-ItemProperty -Path `$key -ErrorAction SilentlyContinue
foreach (`$name in `$names) {
    if (`$null -ne `$item -and `$null -ne `$item.PSObject.Properties[`$name]) { `$present += `$name }
}
Write-Output ('Run values left: ' + (`$present -join ', '))
"@
    $result = Invoke-AsUserScript -Label 'verify' -Script $verify -Environment $environment
    if ($result.ExitCode -ne 0) { throw "la lettura della chiave Run e' uscita con $($result.ExitCode)" }
    $left = @(Get-Content -LiteralPath $result.StdOut | Where-Object { $_ -like 'Run values left: *' } | ForEach-Object { $_.Substring('Run values left: '.Length) -split ', ' } | Where-Object { $_ })
    $observation = @{
        InstallDirectory = (Test-Path -LiteralPath $installDir)
        DaemonRunning = (@(Get-DaemonProcesses -Executable $daemonExe).Count -gt 0)
        Settings = (Test-Path -LiteralPath $settings)
        Marketplace = (Test-Path -LiteralPath $marketplace)
        RunValues = $left
    }
    Write-Host ("residui: cartella d'installazione={0} daemon={1} preferenze={2} marketplace={3} valori Run=[{4}]" -f $observation.InstallDirectory, $observation.DaemonRunning, $observation.Settings, $observation.Marketplace, ($left -join ', '))
    $violation = Get-UninstallViolation -Observation $observation
    if ($null -ne $violation) { throw "la disinstallazione ha lasciato qualcosa: $violation" }
    # La radice di stato ha attraversato la disinstallazione, fuori dal
    # programma: la tolgono la procedura, per identità e log, e chi la cancella
    # a mano, non il disinstallatore.
    $state = Get-StateObservation -Label 'state-uninstalled'
    if (-not $state.Root) { throw "la radice di stato non ha attraversato la disinstallazione: $($script:stateRoot)" }
    Write-Host "la radice di stato e' ancora al suo posto, fuori dal programma: $($script:stateRoot)"
    Write-Host 'PASS: il daemon del pacchetto installato parte, il disinstallatore ha chiamato la disinstallazione dell''account -- che ha fermato il daemon -- e i file del programma sono andati via'
}
catch {
    $script:exitCode = 1
    $message = $_.Exception.Message
    if ($message.StartsWith($script:envMarker)) {
        $script:exitCode = 2
        $message = $message.Substring($script:envMarker.Length)
    }
    Write-Host ''
    Write-Host "ERRORE: $message" -ForegroundColor Red
    Write-Host $_.ScriptStackTrace
}
finally {
    if ($script:workRootCreated -or $script:userName) {
        Write-Phase 'Pulizia'
        try {
            Remove-StateRootAsUser
        }
        catch {
            $script:exitCode = 1
            Write-Host "ERRORE DI PULIZIA DELLA RADICE: $($_.Exception.Message)" -ForegroundColor Red
        }
        try {
            Remove-EphemeralAccount
        }
        catch {
            $script:exitCode = 1
            Write-Host "ERRORE DI PULIZIA: $($_.Exception.Message)" -ForegroundColor Red
        }
        if ($script:workRootCreated) {
            try {
                Remove-Tree -Path $script:workRoot
            }
            catch {
                $script:exitCode = 1
                Write-Host "ERRORE DI PULIZIA: $($_.Exception.Message)" -ForegroundColor Red
            }
        }
    }
}

exit $script:exitCode
