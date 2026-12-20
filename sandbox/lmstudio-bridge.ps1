<#
.SYNOPSIS
  TEST-ONLY, runs INSIDE Windows Sandbox. Listens on http://127.0.0.1:1234/ (loopback of the
  sandbox only) and relays each request through files in C:\ma\sandbox\bridge to the host
  script tools/lmstudio-bridge-host.mjs, which forwards to LM Studio on the host's loopback.
#>
$ErrorActionPreference = 'Stop'
$dir = 'C:\ma\sandbox\bridge'
New-Item -ItemType Directory -Force $dir | Out-Null
$utf8 = New-Object System.Text.UTF8Encoding $false
$allowed = @('GET /v1/models', 'POST /v1/chat/completions')

$listener = New-Object System.Net.HttpListener
$listener.Prefixes.Add('http://127.0.0.1:1234/')
$listener.Start()

while ($listener.IsListening) {
    $ctx = $listener.GetContext()
    $req = $ctx.Request
    $res = $ctx.Response
    try {
        $key = "$($req.HttpMethod) $($req.Url.AbsolutePath)"
        if ($allowed -notcontains $key) {
            $status = 403; $body = '{"error":"bridge: not allowed"}'
        } else {
            $reader = New-Object System.IO.StreamReader($req.InputStream, $utf8)
            $payload = $reader.ReadToEnd(); $reader.Close()
            $id = [guid]::NewGuid().ToString()
            $msg = @{ id = $id; method = $req.HttpMethod; path = $req.Url.AbsolutePath; body = $payload } |
                ConvertTo-Json -Compress -Depth 3
            [IO.File]::WriteAllText("$dir\req-$id.tmp", $msg, $utf8)
            Move-Item "$dir\req-$id.tmp" "$dir\req-$id.json"

            $resFile = "$dir\res-$id.json"
            $deadline = (Get-Date).AddSeconds(300)
            while (-not (Test-Path $resFile) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 100 }
            if (Test-Path $resFile) {
                $r = [IO.File]::ReadAllText($resFile, $utf8) | ConvertFrom-Json
                Remove-Item $resFile -Force
                $status = [int]$r.status; $body = [string]$r.body
            } else {
                Remove-Item "$dir\req-$id.json" -Force -ErrorAction SilentlyContinue
                $status = 504; $body = '{"error":"bridge: host did not answer"}'
            }
        }
    } catch {
        $status = 502; $body = (@{ error = "bridge: $($_.Exception.Message)" } | ConvertTo-Json -Compress)
    }
    $bytes = $utf8.GetBytes($body)
    $res.StatusCode = $status
    $res.ContentType = 'application/json; charset=utf-8'
    $res.ContentLength64 = $bytes.Length
    $res.OutputStream.Write($bytes, 0, $bytes.Length)
    $res.Close()
}
