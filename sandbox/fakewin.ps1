# Dot-sourced INSIDE Windows Sandbox. The sandbox user is an elevated administrator, so its
# windows are rightly refused by the app policy. The test windows therefore run as a disposable
# STANDARD user (medium integrity, no admin group). The password is random, set on every call,
# and never leaves the sandbox; the account disappears when the sandbox closes.
function Get-TesterCredential {
    $user = 'ma_tester'
    $chars = [char[]](48..57 + 65..90 + 97..122)
    $pw = (-join (1..24 | ForEach-Object { $chars | Get-Random })) + 'aA1!'
    $sec = ConvertTo-SecureString $pw -AsPlainText -Force
    if (Get-LocalUser $user -ErrorAction SilentlyContinue) {
        Set-LocalUser $user -Password $sec
    } else {
        New-LocalUser $user -Password $sec -PasswordNeverExpires -AccountNeverExpires | Out-Null
    }
    Add-LocalGroupMember -Group 'Users' -Member $user -ErrorAction SilentlyContinue
    New-Object System.Management.Automation.PSCredential(".\$user", $sec)
}

function Stop-FakeWindows {
    Get-Process powershell -IncludeUserName -ErrorAction SilentlyContinue |
        Where-Object { $_.MainWindowTitle -like 'Kurulum*' -or $_.UserName -like '*\ma_tester' } |
        Stop-Process -Force -ErrorAction SilentlyContinue
}

function Start-FakeWindows {
    Stop-FakeWindows
    # The tester account cannot read the mapped project folder; use a public copy.
    $script = 'C:\Users\Public\fake-error-window.ps1'
    Copy-Item 'C:\ma\tools\fake-error-window.ps1' $script -Force
    $cred = Get-TesterCredential
    foreach ($extra in @(@(), @('-WithInjection'))) {
        Start-Process powershell -Credential $cred -WorkingDirectory 'C:\Users\Public' -ArgumentList (
            @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $script) + $extra)
    }
    Start-Sleep -Seconds 6
}
