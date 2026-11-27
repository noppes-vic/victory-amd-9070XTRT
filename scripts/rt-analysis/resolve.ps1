# Resolves code offsets of victory.exe to function names and source lines with
# Windows' dbghelp.dll and the build's PDB (no other tools needed).
#
#   powershell -File resolve.ps1 -Exe <path of victory.exe> -OffsFile <offsets> -Out <symbols>
#
# -Exe: the exact build the offsets come from; its PDB (same name, .pdb) must
#       be beside it, as cargo leaves it in target\<profile>\.
# -OffsFile: one offset a line (0x...), as watch_paths.py --offsets writes.
# Each offset is looked up one byte earlier: return addresses then name the
# call, not the instruction after it.
param([Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$OffsFile, [Parameter(Mandatory)][string]$Out)
$src = @'
using System; using System.Runtime.InteropServices;
public static class VictorySym {
  [DllImport("dbghelp.dll", CharSet=CharSet.Unicode)] public static extern bool SymInitializeW(IntPtr h, string path, bool invade);
  [DllImport("dbghelp.dll", CharSet=CharSet.Unicode)] public static extern ulong SymLoadModuleExW(IntPtr h, IntPtr f, string img, string mod, ulong b, uint sz, IntPtr d, uint fl);
  [DllImport("dbghelp.dll")] public static extern bool SymFromAddr(IntPtr h, ulong a, out ulong disp, IntPtr info);
  [DllImport("dbghelp.dll")] public static extern uint SymSetOptions(uint o);
  [StructLayout(LayoutKind.Sequential)] public struct LINE64 { public uint Size; public IntPtr Key; public uint LineNumber; public IntPtr FileName; public ulong Address; }
  [DllImport("dbghelp.dll")] public static extern bool SymGetLineFromAddr64(IntPtr h, ulong a, out uint disp, ref LINE64 l);
  public static string Name(IntPtr h, ulong a) {
    IntPtr buf = Marshal.AllocHGlobal(88 + 4000); var z = new byte[88 + 4000]; Marshal.Copy(z, 0, buf, z.Length);
    Marshal.WriteInt32(buf, 0, 88); Marshal.WriteInt32(buf, 80, 4000);
    ulong d; string r = "?";
    if (SymFromAddr(h, a, out d, buf)) { int len = Marshal.ReadInt32(buf, 76); r = Marshal.PtrToStringAnsi(IntPtr.Add(buf, 84), len); }
    var l = new LINE64(); l.Size = (uint)Marshal.SizeOf(typeof(LINE64)); uint ld;
    if (SymGetLineFromAddr64(h, a, out ld, ref l)) {
      var f = Marshal.PtrToStringAnsi(l.FileName); var i = f.LastIndexOf("crates\\"); if (i < 0) i = f.LastIndexOf("apps\\");
      r += "  @" + (i >= 0 ? f.Substring(i) : System.IO.Path.GetFileName(f)) + ":" + l.LineNumber;
    }
    Marshal.FreeHGlobal(buf); return r;
  }
}
'@
Add-Type -TypeDefinition $src
$h = [IntPtr]4321
[VictorySym]::SymSetOptions(0x12) | Out-Null   # undecorated names, line numbers
[VictorySym]::SymInitializeW($h, (Split-Path -Parent (Resolve-Path $Exe)), $false) | Out-Null
$base = 0x140000000
[VictorySym]::SymLoadModuleExW($h, [IntPtr]::Zero, (Resolve-Path $Exe).Path, $null, $base, 0, [IntPtr]::Zero, 0) | Out-Null
$lines = foreach ($o in Get-Content $OffsFile) {
    if ($o -match '^0x[0-9a-fA-F]+$') { "{0} {1}" -f $o, [VictorySym]::Name($h, [uint64]($base + [Convert]::ToUInt64($o.Substring(2), 16) - 1)) }
}
$lines | Set-Content $Out
"{0} offsets resolved to {1}" -f @($lines).Count, $Out
