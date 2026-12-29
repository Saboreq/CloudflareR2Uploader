# Reads which DLLs a Windows program needs, from its import and delay-import tables.

function Get-PeImport {
    [CmdletBinding()]
    [OutputType([string])]
    param([Parameter(Mandatory)][string]$Path)

    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4d -or $bytes[1] -ne 0x5a) { throw "Not a Windows program: $Path" }
    $pe = [BitConverter]::ToInt32($bytes, 0x3c)
    if ([BitConverter]::ToUInt32($bytes, $pe) -ne 0x4550) { throw "Not a Windows program: $Path" }

    $sectionCount = [BitConverter]::ToUInt16($bytes, $pe + 6)
    $optionalSize = [BitConverter]::ToUInt16($bytes, $pe + 20)
    $optional = $pe + 24
    if ([BitConverter]::ToUInt16($bytes, $optional) -ne 0x20b) { throw "Not a 64-bit program: $Path" }
    $directories = $optional + 112
    $sections = $optional + $optionalSize

    # The tables name addresses in memory; the section list says where those are in the file.
    function ConvertTo-Offset([uint32]$Address) {
        for ($index = 0; $index -lt $sectionCount; $index++) {
            $section = $sections + 40 * $index
            $start = [BitConverter]::ToUInt32($bytes, $section + 12)
            $size = [BitConverter]::ToUInt32($bytes, $section + 16)
            if ($Address -ge $start -and $Address -lt $start + $size) {
                return [int]($Address - $start + [BitConverter]::ToUInt32($bytes, $section + 20))
            }
        }
        throw "The import table points outside the file: $Path"
    }

    # Directory number, size of one entry, and where the entry keeps the address of the name.
    foreach ($table in @(@(1, 20, 12), @(13, 32, 4))) {
        $address = [BitConverter]::ToUInt32($bytes, $directories + 8 * $table[0])
        if ($address -eq 0) { continue }
        $entry = ConvertTo-Offset $address
        while (($name = [BitConverter]::ToUInt32($bytes, $entry + $table[2])) -ne 0) {
            $start = ConvertTo-Offset $name
            $end = [Array]::IndexOf($bytes, [byte]0, $start)
            [System.Text.Encoding]::ASCII.GetString($bytes, $start, $end - $start)
            $entry += $table[1]
        }
    }
}

# The C runtime has to be inside the program. Otherwise it needs a package from Microsoft that many PCs lack.
function Assert-StaticCRuntime {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$Path)

    $imports = @(Get-PeImport -Path $Path)
    if ($imports.Count -eq 0) { throw "No imports were found, so nothing was checked: $Path" }
    $runtime = @($imports | Where-Object { $_ -match '^(vcruntime|msvcp|msvcr|concrt|vccorlib|ucrtbase|api-ms-win-crt-)' })
    if ($runtime.Count -gt 0) { throw "$([System.IO.Path]::GetFileName($Path)) needs the Visual C++ runtime: $($runtime -join ', ')" }
}
