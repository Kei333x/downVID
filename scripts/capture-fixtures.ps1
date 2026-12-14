#Requires -Version 7.0
<#
.SYNOPSIS
    Captures the output of `yt-dlp -J` for a list of public URLs and saves it, sanitized, in tests/fixtures/ytdlp/.

.DESCRIPTION
    For each case in the $Cases table it runs yt-dlp (`single` mode: `-J --no-playlist`, `flat` mode:
    `-J --flat-playlist --playlist-end 50`), strips sensitive data from the JSON (signed URLs with IP/expiry,
    HTTP headers, cookies, fragments) and writes `tests/fixtures/ytdlp/<name>.json` indented with 1 space.

    Sanitizing applied:
      - in every `formats[]` object: `url`, `manifest_url`, `fragment_base_url` -> "https://redacted.invalid/";
        `fragments` and `http_headers` removed;
      - at the video level: `http_headers`, `cookies`, `_format_sort_fields`, `requested_*` removed;
        signed `url`, `manifest_url`, `original_url`-like values redacted; `thumbnail`/`thumbnails[].url` kept;
      - `subtitles` and `automatic_captions`: the file `url`s are signed (YouTube) -> redacted;
      - `cookies` and `http_headers` removed from every object at any depth (Wikimedia puts a GeoIP cookie
        with the user's city in every format);
      - sensitive query parameters (token, signature, Policy, Key-Pair-Id, X-Amz-*, expires, ...) are dropped from
        every http(s) URL (`original_url`, `webpage_url`, ...) and the opaque query of i.ytimg.com thumbnails is dropped;
      - for the $PersonalUploaders cases every uploader/channel/creator/artist field and URL, and `title`,
        `fulltitle`, `alt_title`, are replaced by placeholders (recursively over `entries`);
      - final check: no string may contain a signing parameter (`ip=`, `expire(s)=`, `sig=`, `signature=`, `token=`,
        `policy=`, `key-pair-id=`, `hdnea=`), an IPv4/IPv6 address or `user:pass@` URL credentials.
    If a file exceeds 1 MB after sanitizing, `automatic_captions` is reduced to 3 languages.

    Needs the network. Tests must NOT use this script: they only read the generated files.

.PARAMETER YtDlp
    Path of yt-dlp (default: <repo>/src-tauri/binaries/yt-dlp-x86_64-pc-windows-msvc.exe; the binaries are not in
    git).
.PARAMETER Deno
    Path of deno, the JS runtime yt-dlp uses for YouTube (default analogous to -YtDlp).
.PARAMETER Only
    Regenerate only the cases with these names (e.g. -Only yt_basic,yt_subs).
.PARAMETER OutDir
    Destination folder (default: <repo>/tests/fixtures/ytdlp).

.EXAMPLE
    pwsh -NoProfile -File scripts/capture-fixtures.ps1
    pwsh -NoProfile -File scripts/capture-fixtures.ps1 -Only yt_basic -YtDlp C:\path\yt-dlp.exe -Deno C:\path\deno.exe
#>
[CmdletBinding()]
param(
    [string]$YtDlp,
    [string]$Deno,
    [string[]]$Only,
    [string]$OutDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# ---------------------------------------------------------------------------------------------------------------
# Constants
# ---------------------------------------------------------------------------------------------------------------
$Triple   = 'x86_64-pc-windows-msvc'
$RepoRoot = Split-Path -Parent $PSScriptRoot
if (-not $YtDlp)  { $YtDlp  = Join-Path $RepoRoot "src-tauri\binaries\yt-dlp-$Triple.exe" }
if (-not $Deno)   { $Deno   = Join-Path $RepoRoot "src-tauri\binaries\deno-$Triple.exe" }
if (-not $OutDir) { $OutDir = Join-Path $RepoRoot 'tests\fixtures\ytdlp' }

$Redacted      = 'https://redacted.invalid/'
$MaxBytes      = 1MB
$KeepAutoCaps  = 3                      # automatic_captions languages to keep if the file is too large
$PreferredLang = @('en', 'it')          # languages to prefer when reducing automatic_captions
# Signing parameters (unanchored, case-insensitive patterns; Wikimedia's "GeoIP=" must trigger the error).
$SigningParamRx = '(?i)ip=|expires?=|sig=|signature=|token=|policy=|key-pair-id=|hdnea='
# A standalone IPv4 (the lookarounds exclude codec strings such as "vp09.00.11.08" or "av01.0.00M.08.0.110.05").
$Ipv4Rx         = '(?<![\w.])(?:\d{1,3}\.){3}\d{1,3}(?![\w.])'
# A standalone IPv6 literal: full form, or compressed with "::" (bare "::" and "[00:01:02]" timestamps do not match).
$Ipv6Rx         = '(?<![\w:])(?:(?:[0-9a-f]{1,4}:){7}[0-9a-f]{1,4}|[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,6}::(?:[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,6})?|::[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,6})(?![\w:])'
# Credentials in a URL authority ("user:pass@host", also percent-encoded).
$UrlCredsRx     = '://[^/\s?#@]+(?::|%3A)[^/\s?#@]+(?:@|%40)'
$ForbiddenRx    = "(?i)$($SigningParamRx.Substring(4))|$Ipv4Rx|$Ipv6Rx|$UrlCredsRx"
# Query parameters dropped from every http(s) URL in the file (the public resource is identified by the others, e.g. ?v=<id>).
$SensitiveParamRx = '(?i)^(?:ip|expires?|sig|signature|token|access_token|policy|key-pair-id|hdnea|x-amz-.+|auth|authorization|api_?key)$'
$SensitiveKeys = @('cookies', 'http_headers', '__x_forwarded_for_ip')   # removed from EVERY object of the JSON (also inside the formats)
$EmailRx           = '[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}'
# Cases whose uploader is a private person: every uploader/channel/creator/artist field and the titles are replaced
# by placeholders.
$PersonalUploaders = @('yt_basic', 'yt_4k_hdr', 'yt_8k', 'wikimedia_video', 'archive_org')
$PersonalNameKeys  = @('uploader', 'channel', 'creator', 'creators', 'artist', 'artists', 'album_artist', 'album_artists',
                       'composer', 'composers', 'performer', 'author', 'authors', 'owner', 'playlist_uploader', 'playlist_channel')
$PersonalIdKeys    = @('uploader_id', 'channel_id', 'playlist_uploader_id', 'playlist_channel_id')
$PersonalUrlKeys   = @('uploader_url', 'channel_url', 'playlist_uploader_url', 'playlist_channel_url')
$PersonalTitleKeys = @('title', 'fulltitle', 'alt_title')

# Cases: file name (without .json), URL, mode. Source and license are documented in tests/fixtures/README.md.
$Cases = @(
    @{ Name = 'yt_basic';          Mode = 'single'; Url = 'https://www.youtube.com/watch?v=jNQXAC9IVRw' }
    @{ Name = 'yt_4k_hdr';         Mode = 'single'; Url = 'https://www.youtube.com/watch?v=tO01J-M3g0U' }
    @{ Name = 'yt_8k';             Mode = 'single'; Url = 'https://www.youtube.com/watch?v=1La4QzGeaaQ' }
    @{ Name = 'yt_60fps';          Mode = 'single'; Url = 'https://www.youtube.com/watch?v=aqz-KE-bpKQ' }
    @{ Name = 'yt_subs';           Mode = 'single'; Url = 'https://www.youtube.com/watch?v=eRsGyueVLvQ' }
    @{ Name = 'yt_chapters';       Mode = 'single'; Url = 'https://www.youtube.com/watch?v=StnulcC9-3U' }
    @{ Name = 'yt_short';          Mode = 'single'; Url = 'https://www.youtube.com/shorts/l6PAhdKxa2c' }
    @{ Name = 'yt_playlist_small'; Mode = 'flat';   Url = 'https://www.youtube.com/playlist?list=PLa1F2ddGya__t5L-fgRpzUZmbjFLTDI1o' }
    @{ Name = 'yt_channel';        Mode = 'flat';   Url = 'https://www.youtube.com/@BlenderStudio/videos' }
    @{ Name = 'archive_org';       Mode = 'single'; Url = 'https://archive.org/details/BigBuckBunny_124' }
    @{ Name = 'wikimedia_video';   Mode = 'single'; Url = 'https://commons.wikimedia.org/wiki/File:Big_Buck_Bunny_4K.webm' }
    @{ Name = 'bandcamp_track';    Mode = 'single'; Url = 'https://youtube-dl.bandcamp.com/track/youtube-dl-test-song' }
    @{ Name = 'peertube_video';    Mode = 'single'; Url = 'https://framatube.org/w/9c9de5e8-0a1e-484a-b099-e80766180a6d' }
    @{ Name = 'dailymotion_video'; Mode = 'single'; Url = 'https://www.dailymotion.com/video/x5kesuj' }
)

# ---------------------------------------------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------------------------------------------
function Write-Step([string]$Name, [string]$Message) { Write-Host ("[{0,-17}] {1}" -f $Name, $Message) }
function Write-Ok  ([string]$Name, [string]$Message) { Write-Host ("[{0,-17}] {1}" -f $Name, $Message) -ForegroundColor Green }
function Write-Bad ([string]$Name, [string]$Message) { Write-Host ("[{0,-17}] {1}" -f $Name, $Message) -ForegroundColor Red }

function Invoke-YtDlp([string]$Url, [string]$Mode) {
    # Runs yt-dlp and returns @{ ExitCode; StdOut; StdErr }. stdout is read as UTF-8 (yt-dlp uses --encoding utf-8).
    $argv = [Collections.Generic.List[string]]@('-J', '--ignore-config', '--no-plugin-dirs', '--no-warnings', '--no-colors', '--encoding', 'utf-8', '--js-runtimes', "deno:$Deno")
    switch ($Mode) {
        'single' { $argv.AddRange([string[]]@('--no-playlist')) }
        'flat'   { $argv.AddRange([string[]]@('--flat-playlist', '--playlist-end', '50')) }
        default  { throw "unknown mode: $Mode" }
    }
    $argv.Add('--'); $argv.Add($Url)

    $psi = [Diagnostics.ProcessStartInfo]::new($YtDlp)
    foreach ($a in $argv) { $psi.ArgumentList.Add($a) }
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    $psi.StandardErrorEncoding = [Text.UTF8Encoding]::new($false)
    $proc = [Diagnostics.Process]::Start($psi)
    $errTask = $proc.StandardError.ReadToEndAsync()
    $stdout = $proc.StandardOutput.ReadToEnd()
    $proc.WaitForExit()
    return @{ ExitCode = $proc.ExitCode; StdOut = $stdout; StdErr = $errTask.Result.Trim() }
}

function Read-JsonToken([string]$Text) {
    # Newtonsoft with DateParseHandling=None: strings that look like dates stay strings.
    $reader = [Newtonsoft.Json.JsonTextReader]::new([IO.StringReader]::new($Text))
    $reader.DateParseHandling = [Newtonsoft.Json.DateParseHandling]::None
    # JObject is enumerable: without -NoEnumerate PowerShell would unroll it into its properties.
    try { Write-Output -NoEnumerate ([Newtonsoft.Json.Linq.JToken]::ReadFrom($reader)) } finally { $reader.Close() }
}

function Write-JsonToken([Newtonsoft.Json.Linq.JToken]$Token) {
    # JSON indented with 1 space, Unicode not escaped, LF newlines.
    $sw = [IO.StringWriter]::new()
    $sw.NewLine = "`n"
    $w = [Newtonsoft.Json.JsonTextWriter]::new($sw)
    $w.Formatting = [Newtonsoft.Json.Formatting]::Indented
    $w.Indentation = 1
    $w.IndentChar = ' '
    $Token.WriteTo($w)
    $w.Flush()
    return $sw.ToString() + "`n"
}

function Set-Redacted([Newtonsoft.Json.Linq.JObject]$Obj, [string]$Key) {
    $prop = $Obj.Property($Key)
    if ($null -ne $prop -and $prop.Value -is [Newtonsoft.Json.Linq.JValue] -and $prop.Value.Type -eq [Newtonsoft.Json.Linq.JTokenType]::String) {
        $prop.Value = [Newtonsoft.Json.Linq.JValue]::new($Redacted)
    }
}

function Set-Placeholder([Newtonsoft.Json.Linq.JObject]$Obj, [string]$Key, [string]$Value) {
    # Replaces a string (or each string of an array) with the placeholder; null and other types are left alone.
    $cur = $Obj[$Key]
    if ($cur -is [Newtonsoft.Json.Linq.JArray]) {
        $Obj[$Key] = [Newtonsoft.Json.Linq.JArray]::new([Newtonsoft.Json.Linq.JValue]::new($Value))
    }
    elseif ($cur -is [Newtonsoft.Json.Linq.JValue] -and $cur.Type -eq [Newtonsoft.Json.Linq.JTokenType]::String) {
        $Obj[$Key] = [Newtonsoft.Json.Linq.JValue]::new($Value)
    }
}

function Remove-Keys([Newtonsoft.Json.Linq.JObject]$Obj, [string[]]$Keys) {
    foreach ($k in $Keys) { [void]$Obj.Remove($k) }
}

function Clear-Format([Newtonsoft.Json.Linq.JObject]$Fmt) {
    foreach ($k in 'url', 'manifest_url', 'fragment_base_url') { Set-Redacted $Fmt $k }
    Remove-Keys $Fmt (@('fragments') + $SensitiveKeys)
}

function Remove-SensitiveKeys([Newtonsoft.Json.Linq.JToken]$Token) {
    # Removes $SensitiveKeys from every object, at any depth (e.g. Wikimedia's per-format `cookies`).
    if ($Token -is [Newtonsoft.Json.Linq.JObject]) {
        Remove-Keys $Token $SensitiveKeys
        foreach ($p in @($Token.Properties())) { Remove-SensitiveKeys $p.Value }
    }
    elseif ($Token -is [Newtonsoft.Json.Linq.JArray]) {
        foreach ($item in $Token) { Remove-SensitiveKeys $item }
    }
}

function Clear-SubtitleMap([Newtonsoft.Json.Linq.JToken]$Map) {
    # subtitles / automatic_captions: { lang: [ { ext, url, name }, ... ] } - the URLs are signed (YouTube).
    if ($Map -isnot [Newtonsoft.Json.Linq.JObject]) { return }
    foreach ($langProp in @($Map.Properties())) {
        if ($langProp.Value -isnot [Newtonsoft.Json.Linq.JArray]) { continue }
        foreach ($entry in $langProp.Value) {
            if ($entry -is [Newtonsoft.Json.Linq.JObject]) { Set-Redacted $entry 'url' }
        }
    }
}

function Clear-InfoDict([Newtonsoft.Json.Linq.JObject]$Info, [bool]$IsEntry) {
    # Sanitizes an info-dict (video, playlist or playlist entry). Recursive over the entries.
    $formats = $Info['formats']
    if ($formats -is [Newtonsoft.Json.Linq.JArray]) {
        foreach ($f in $formats) { if ($f -is [Newtonsoft.Json.Linq.JObject]) { Clear-Format $f } }
    }

    $toRemove = $SensitiveKeys + @('_format_sort_fields', 'fragments')
    $toRemove += @($Info.Properties() | Where-Object { $_.Name -like 'requested_*' } | ForEach-Object Name)
    Remove-Keys $Info $toRemove

    # Third-party personal data that the parser tests do not need: comments, free-text descriptions,
    # and (for the cases listed in $PersonalUploaders) the name and address of the uploader.
    Remove-Keys $Info @('comments')
    if ($Info['description'] -is [Newtonsoft.Json.Linq.JValue]) { $Info['description'] = [Newtonsoft.Json.Linq.JValue]::new('Sample description.') }
    if ($script:AnonymizeUploader) {
        foreach ($k in $PersonalNameKeys) { Set-Placeholder $Info $k 'Sample Channel' }
        foreach ($k in $PersonalIdKeys)   { Set-Placeholder $Info $k $(if ($k -like '*channel*') { 'UC0000000000000000000000' } else { '@samplechannel' }) }
        foreach ($k in $PersonalUrlKeys)  { Set-Placeholder $Info $k 'https://media.example/samplechannel' }
        foreach ($k in $PersonalTitleKeys) { Set-Placeholder $Info $k 'Sample video' }
        Remove-Keys $Info @('location')
        # Tags often repeat the uploader's name.
        if ($Info['tags'] -is [Newtonsoft.Json.Linq.JArray]) { $Info['tags'] = [Newtonsoft.Json.Linq.JArray]::new() }
    }

    # Top-level `url`: in single-format videos (SoundCloud, Bandcamp, ...) it is the signed media URL.
    # In "flat" entries (`_type: url`) it is instead the page's public URL and the parser needs it: we keep it.
    $isFlatEntry = $IsEntry -and ($null -ne $Info['_type']) -and ($Info['_type'].ToString() -in @('url', 'url_transparent'))
    if (-not $isFlatEntry) { Set-Redacted $Info 'url' }
    foreach ($k in 'manifest_url', 'fragment_base_url') { Set-Redacted $Info $k }

    Clear-SubtitleMap $Info['subtitles']
    Clear-SubtitleMap $Info['automatic_captions']

    $entries = $Info['entries']
    if ($entries -is [Newtonsoft.Json.Linq.JArray]) {
        foreach ($e in $entries) { if ($e -is [Newtonsoft.Json.Linq.JObject]) { Clear-InfoDict $e $true } }
    }
}

function Protect-Emails([Newtonsoft.Json.Linq.JToken]$Token) {
    # Replaces every e-mail address in any string value with a placeholder.
    if ($Token -is [Newtonsoft.Json.Linq.JValue]) {
        if ($Token.Type -eq [Newtonsoft.Json.Linq.JTokenType]::String) {
            $Token.Value = [regex]::Replace([string]$Token.Value, $EmailRx, 'user@example.com')
        }
        return
    }
    foreach ($child in @($Token.Children())) { Protect-Emails $child }
}

function Clear-UrlQuery([string]$Url) {
    # i.ytimg.com thumbnails: the whole query (?sqp=..., &rs=...) is opaque and dropped.
    # Any other http(s) URL: only the parameters matching $SensitiveParamRx are dropped.
    if ($Url -notmatch '^https?://' -or $Url.IndexOf('?') -lt 0) { return $Url }
    $hash = $Url.IndexOf('#')
    $frag = if ($hash -ge 0) { $Url.Substring($hash) } else { '' }
    $noFrag = if ($hash -ge 0) { $Url.Substring(0, $hash) } else { $Url }
    $q = $noFrag.IndexOf('?')
    $base = $noFrag.Substring(0, $q)
    if ($base -match '^https?://[^/]*\.ytimg\.com(/|$)') { return $base + $frag }
    $kept = @($noFrag.Substring($q + 1) -split '&' | Where-Object { $_ -and (($_ -split '=', 2)[0] -notmatch $SensitiveParamRx) })
    if ($kept.Count -eq 0) { return $base + $frag }
    return $base + '?' + ($kept -join '&') + $frag
}

function Protect-Urls([Newtonsoft.Json.Linq.JToken]$Token) {
    # Applies Clear-UrlQuery to every string value (original_url, webpage_url, thumbnails, ...).
    if ($Token -is [Newtonsoft.Json.Linq.JValue]) {
        if ($Token.Type -eq [Newtonsoft.Json.Linq.JTokenType]::String) {
            $Token.Value = Clear-UrlQuery ([string]$Token.Value)
        }
        return
    }
    foreach ($child in @($Token.Children())) { Protect-Urls $child }
}

function Limit-AutomaticCaptions([Newtonsoft.Json.Linq.JObject]$Info) {
    # Reduces automatic_captions to $KeepAutoCaps languages (preferred ones first). Returns $true if it removed anything.
    $caps = $Info['automatic_captions']
    if ($caps -isnot [Newtonsoft.Json.Linq.JObject]) { return $false }
    $langs = @($caps.Properties() | ForEach-Object Name)
    if ($langs.Count -le $KeepAutoCaps) { return $false }
    $keep = [Collections.Generic.List[string]]::new()
    foreach ($l in $PreferredLang) { if ($l -in $langs -and $keep.Count -lt $KeepAutoCaps) { $keep.Add($l) } }
    foreach ($l in ($langs | Sort-Object)) { if ($l -notin $keep -and $keep.Count -lt $KeepAutoCaps) { $keep.Add($l) } }
    foreach ($l in $langs) { if ($l -notin $keep) { [void]$caps.Remove($l) } }
    return $true
}

function Find-ForbiddenStrings([Newtonsoft.Json.Linq.JToken]$Token, [string]$Path = '$') {
    # Returns the paths of the strings that contain signed parameters or IPv4 addresses.
    # Note: JObject is "dynamic" in PowerShell, so `.Type` is not reliable: use `-is` tests.
    if ($Token -is [Newtonsoft.Json.Linq.JObject]) {
        foreach ($p in $Token.Properties()) { Find-ForbiddenStrings $p.Value "$Path.$($p.Name)" }
    }
    elseif ($Token -is [Newtonsoft.Json.Linq.JArray]) {
        $i = 0
        foreach ($item in $Token) { Find-ForbiddenStrings $item "$Path[$i]"; $i++ }
    }
    elseif ($Token -is [Newtonsoft.Json.Linq.JValue] -and $Token.Type -eq [Newtonsoft.Json.Linq.JTokenType]::String) {
        $s = $Token.ToString()
        # Only the location is reported: the value itself must not end up in a console or CI log.
        if ($s -match $ForbiddenRx) { "${Path} (string of $($s.Length) characters)" }
    }
}

# ---------------------------------------------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------------------------------------------
foreach ($bin in $YtDlp, $Deno) {
    if (-not (Test-Path -LiteralPath $bin)) {
        throw "binary not found: $bin (run scripts/fetch-sidecars.ps1 or pass -YtDlp/-Deno)"
    }
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$version = (& $YtDlp --version).Trim()
Write-Step 'capture' "yt-dlp $version, deno: $Deno"
Write-Step 'capture' "destination: $OutDir"

if ($Only) { $Only = @($Only | ForEach-Object { $_ -split ',' } | ForEach-Object Trim | Where-Object { $_ }) }  # `pwsh -File` passes "a,b" as a single string
$selected = if ($Only) { $Cases | Where-Object { $_.Name -in $Only } } else { $Cases }
if (-not $selected) { throw "no case selected (valid names: $($Cases.Name -join ', '))" }

$failures = [Collections.Generic.List[string]]::new()
foreach ($case in $selected) {
    $name = $case.Name
    $dest = Join-Path $OutDir "$name.json"
    try {
        Write-Step $name "$($case.Mode) $($case.Url)"
        $run = Invoke-YtDlp -Url $case.Url -Mode $case.Mode
        if ($run.ExitCode -ne 0 -or [string]::IsNullOrWhiteSpace($run.StdOut)) {
            throw "yt-dlp exit $($run.ExitCode): $($run.StdErr)"
        }

        $info = Read-JsonToken $run.StdOut
        if ($info -isnot [Newtonsoft.Json.Linq.JObject]) { throw 'unexpected output (not a JSON object)' }
        $script:AnonymizeUploader = $name -in $PersonalUploaders
        Clear-InfoDict $info $false
        Protect-Urls $info
        Protect-Emails $info
        Remove-SensitiveKeys $info

        $text = Write-JsonToken $info
        $bytes = [Text.Encoding]::UTF8.GetByteCount($text)
        if ($bytes -gt $MaxBytes) {
            if (Limit-AutomaticCaptions $info) {
                $text = Write-JsonToken $info
                $bytes = [Text.Encoding]::UTF8.GetByteCount($text)
                Write-Step $name "automatic_captions reduced to $KeepAutoCaps languages ($bytes bytes)"
            }
            if ($bytes -gt $MaxBytes) { throw "fixture too large even after the reduction: $bytes bytes" }
        }

        $bad = @(Find-ForbiddenStrings $info)
        if ($bad.Count -gt 0) { throw "leftover sensitive data:`n  " + ($bad -join "`n  ") }

        # Validate the serialized text before it replaces the fixture, so a rejected capture never lands on disk.
        $text | ConvertFrom-Json -Depth 64 | Out-Null
        if ($text -match $SigningParamRx) {
            throw 'the serialized fixture still contains a signing parameter'
        }
        [IO.File]::WriteAllText($dest, $text, [Text.UTF8Encoding]::new($false))

        $kind = if ($null -ne $info['_type']) { $info['_type'].ToString() } else { 'video' }
        $summary = if ($kind -eq 'playlist') { "playlist, $(@($info['entries']).Count) entries" }
                   else { "$(@($info['formats']).Count) formats" }
        Write-Ok $name "saved ($bytes bytes, $summary)"
    }
    catch {
        Write-Bad $name "ERROR: $($_.Exception.Message)"
        $failures.Add($name)
    }
}

if ($failures.Count -gt 0) {
    Write-Bad 'capture' "failed: $($failures -join ', ')"
    exit 1
}
Write-Ok 'capture' "done: $(@($selected).Count) fixtures"
