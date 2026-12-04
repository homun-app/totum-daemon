#Requires -Version 7.0
<#
.SYNOPSIS
Agente di TB-08 e T19 su Windows: esegue un'azione con il token dell'account
che lo avvia e scrive l'esito in JSON.

.DESCRIPTION
Avviato da tb08-windows.ps1 con Start-Process -Credential, mai a mano. Non
crea account, non legge credenziali e non modifica nulla fuori dai percorsi
che riceve. Le azioni:

- run-daemon: imposta LOCALAPPDATA e avvia il daemon, con stdout e stderr nei
  file indicati; esce con l'uscita del daemon.
- matrix: per ogni operazione prepara un albero proprio, esegue l'operazione
  su di esso (controllo positivo), lo ricrea ed esegue la stessa operazione sul
  bersaglio. Registra per ciascuna riuscita, tipo di eccezione e codice.
- manifest: elenca nome, dimensione e data dei file della radice con SHA-256,
  escluso il contenuto di state.lock, che il daemon tiene aperto.
- grant e revoke: aggiungono o tolgono con icacls una voce per un principale
  su un percorso; l'account che le esegue deve poterne modificare la DACL.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('run-daemon', 'matrix', 'manifest', 'grant', 'revoke')]
    [string] $Action,

    [string] $Daemon = '',
    [string] $LocalAppData = '',
    [string] $StdOut = '',
    [string] $StdErr = '',
    [string] $Target = '',
    [string] $OwnParent = '',
    [string] $Principal = '',
    [string] $Rights = '',
    [string] $Result = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Write-Result {
    param([Parameter(Mandatory = $true)] $Value)
    $json = $Value | ConvertTo-Json -Depth 6
    [System.IO.File]::WriteAllText($Result, $json, [System.Text.UTF8Encoding]::new($false))
}

function Get-Failure {
    param([Parameter(Mandatory = $true)] $ErrorRecord)
    $exception = $ErrorRecord.Exception
    while ($exception -is [System.Management.Automation.RuntimeException] -and $null -ne $exception.InnerException) {
        $exception = $exception.InnerException
    }
    $native = $null
    if ($exception -is [System.ComponentModel.Win32Exception]) { $native = $exception.NativeErrorCode }
    $hresult = $exception.HResult
    # 0x80070005 e' ERROR_ACCESS_DENIED; 0x80070020 la violazione di
    # condivisione, che NON e' un diniego dei permessi.
    $denied = ($exception -is [System.UnauthorizedAccessException]) -or
        ($hresult -eq -2147024891) -or ($native -eq 5)
    return [ordered]@{
        ok      = $false
        denied  = [bool]$denied
        type    = $exception.GetType().FullName
        hresult = ('0x{0:X8}' -f $hresult)
        message = $exception.Message
    }
}

function Invoke-Operation {
    param([string] $Op, [string] $Root)
    $parent = Split-Path -Parent $Root
    try {
        switch ($Op) {
            'list' { $null = Get-ChildItem -LiteralPath $Root -Force -ErrorAction Stop }
            'read_config' { $null = [System.IO.File]::ReadAllBytes((Join-Path $Root 'config.json')) }
            'read_identity' { $null = [System.IO.File]::ReadAllBytes((Join-Path $Root 'identity.json')) }
            'read_controllers' { $null = [System.IO.File]::ReadAllBytes((Join-Path $Root 'controllers.json')) }
            'read_lock' {
                $s = [System.IO.File]::Open((Join-Path $Root 'state.lock'), 'Open', 'Read', 'ReadWrite')
                $s.Dispose()
            }
            'open_lock' {
                $s = [System.IO.File]::Open((Join-Path $Root 'state.lock'), 'Open', 'Write', 'ReadWrite')
                $s.Dispose()
            }
            'create_file' { [System.IO.File]::WriteAllText((Join-Path $Root 'oggetto-esterno'), 'x') }
            'rename' { [System.IO.Directory]::Move($Root, "$Root.rinominato") }
            'replace' {
                [System.IO.Directory]::Delete($Root, $true)
                $null = [System.IO.Directory]::CreateDirectory($Root)
            }
            'read_acl' { $null = Get-Acl -LiteralPath $Root -ErrorAction Stop }
            'write_acl' {
                # In .NET moderno GetAccessControl e SetAccessControl sono
                # estensioni statiche di FileSystemAclExtensions, non metodi
                # di DirectoryInfo.
                $info = [System.IO.DirectoryInfo]::new($Root)
                $acl = [System.IO.FileSystemAclExtensions]::GetAccessControl($info)
                $everyone = [System.Security.Principal.SecurityIdentifier]::new('S-1-1-0')
                $rule = [System.Security.AccessControl.FileSystemAccessRule]::new($everyone, 'Read', 'Allow')
                $acl.AddAccessRule($rule)
                [System.IO.FileSystemAclExtensions]::SetAccessControl($info, $acl)
            }
            'rename_ancestor' { [System.IO.Directory]::Move($parent, "$parent.rinominato") }
            default { throw "operazione sconosciuta: $Op" }
        }
        return [ordered]@{ ok = $true; denied = $false; type = ''; hresult = ''; message = '' }
    }
    catch {
        return Get-Failure -ErrorRecord $_
    }
}

function New-OwnTree {
    if (Test-Path -LiteralPath $OwnParent) {
        Remove-Item -LiteralPath $OwnParent -Recurse -Force
    }
    $root = Join-Path $OwnParent 'totum-copy'
    $null = New-Item -ItemType Directory -Path $root -Force
    foreach ($name in 'config.json', 'identity.json', 'controllers.json', 'state.lock') {
        [System.IO.File]::WriteAllText((Join-Path $root $name), '')
    }
    return $root
}

switch ($Action) {
    'run-daemon' {
        $env:LOCALAPPDATA = $LocalAppData
        $process = Start-Process -FilePath $Daemon -NoNewWindow -PassThru `
            -RedirectStandardOutput $StdOut -RedirectStandardError $StdErr
        $process.WaitForExit()
        exit $process.ExitCode
    }
    'matrix' {
        $ops = @('list', 'read_config', 'read_identity', 'read_controllers', 'read_lock', 'open_lock',
            'create_file', 'rename', 'replace', 'read_acl', 'write_acl', 'rename_ancestor')
        $entries = [System.Collections.Generic.List[object]]::new()
        foreach ($op in $ops) {
            $own = New-OwnTree
            $control = Invoke-Operation -Op $op -Root $own
            $null = New-OwnTree
            $deny = Invoke-Operation -Op $op -Root $Target
            $entries.Add([ordered]@{ op = $op; control = $control; deny = $deny })
        }
        if (Test-Path -LiteralPath $OwnParent) { Remove-Item -LiteralPath $OwnParent -Recurse -Force }
        if (Test-Path -LiteralPath "$OwnParent.rinominato") { Remove-Item -LiteralPath "$OwnParent.rinominato" -Recurse -Force }
        Write-Result -Value $entries
    }
    'manifest' {
        $lines = [System.Collections.Generic.List[string]]::new()
        foreach ($item in Get-ChildItem -LiteralPath $Target -Force -File | Sort-Object Name) {
            # Il daemon tiene state.lock e journal.redb aperti senza
            # condivisione: per questi restano nome, dimensione e data. Solo
            # la violazione di condivisione e' ammessa; ogni altro errore
            # interrompe il manifest.
            $hash = ''
            if ($item.Name -ne 'state.lock') {
                try {
                    $hash = (Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256 -ErrorAction Stop).Hash
                }
                catch {
                    $inner = $_.Exception
                    while ($null -ne $inner.InnerException) { $inner = $inner.InnerException }
                    # 0x80070020, ERROR_SHARING_VIOLATION.
                    $sharing = ($inner.HResult -eq -2147024864) -or
                        (($inner -is [System.IO.IOException]) -and ($inner.Message -match 'used by another process'))
                    if (-not $sharing) { throw }
                    $hash = 'in-uso-esclusivo'
                }
            }
            $lines.Add("$($item.Name) $($item.Length) $($item.LastWriteTimeUtc.Ticks) $hash")
        }
        foreach ($item in Get-ChildItem -LiteralPath $Target -Force -Directory | Sort-Object Name) {
            $lines.Add("$($item.Name)/ $($item.LastWriteTimeUtc.Ticks)")
        }
        Write-Result -Value @{ lines = @($lines) }
    }
    'grant' {
        $output = & icacls.exe $Target '/grant' "${Principal}:$Rights" 2>&1
        Write-Result -Value @{ exit = $LASTEXITCODE; output = ($output -join "`n") }
        exit $LASTEXITCODE
    }
    'revoke' {
        $output = & icacls.exe $Target '/remove:g' $Principal 2>&1
        Write-Result -Value @{ exit = $LASTEXITCODE; output = ($output -join "`n") }
        exit $LASTEXITCODE
    }
}
