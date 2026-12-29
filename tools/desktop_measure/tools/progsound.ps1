# progsound.ps1 -Id <process> -Seconds <n> -Out <file.wav>: records what one program (and what it started) plays, and nothing else, as 48 kHz stereo WAV, through Windows' process loopback. Prints the wall clock of the first sample.
param([int]$Id,[double]$Seconds=10,[string]$Out)
$ErrorActionPreference='Stop'
Add-Type -TypeDefinition @'
using System; using System.IO; using System.Runtime.InteropServices; using System.Threading; using System.Diagnostics;
[ComImport, Guid("94ea2b94-e9cc-49e0-c0ff-ee64ca8f5b90"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)] public interface IAgileObject {}
[ComImport, Guid("72A22D78-CDE4-431D-B8CC-843A71199B6D"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)] public interface IOp { void GetActivateResult(out int hr, [MarshalAs(UnmanagedType.IUnknown)] out object o); }
[ComImport, Guid("41D949AB-9862-444A-80F6-C261334DA5EB"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)] public interface IHandler { void ActivateCompleted(IOp op); }
[ComImport, Guid("1CB9AD4C-DBFA-4c32-B178-C2F568A703B2"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)] public interface IAudioClient {
  void Initialize(int share, uint flags, long dur, long per, IntPtr fmt, IntPtr session); void GetBufferSize(out uint n); void GetStreamLatency(out long l); void GetCurrentPadding(out uint p);
  void IsFormatSupported(int s, IntPtr f, out IntPtr c); void GetMixFormat(out IntPtr f); void GetDevicePeriod(out long a, out long b); void Start(); void Stop(); void Reset(); void SetEventHandle(IntPtr h);
  void GetService([MarshalAs(UnmanagedType.LPStruct)] Guid iid, [MarshalAs(UnmanagedType.IUnknown)] out object o); }
[ComImport, Guid("C8ADBD64-E71E-48a0-A4DE-185C395CD317"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)] public interface ICapture {
  [PreserveSig] int GetBuffer(out IntPtr data, out uint frames, out uint flags, out ulong pos, out ulong qpc); [PreserveSig] int ReleaseBuffer(uint n); [PreserveSig] int GetNextPacketSize(out uint n); }
public class Done : IHandler, IAgileObject { public ManualResetEvent E = new ManualResetEvent(false); public void ActivateCompleted(IOp op) { E.Set(); } }
public static class ProgSound {
  [DllImport("Mmdevapi.dll", ExactSpelling = true, CharSet = CharSet.Unicode, PreserveSig = false)] static extern void ActivateAudioInterfaceAsync(string path, [MarshalAs(UnmanagedType.LPStruct)] Guid iid, IntPtr prop, IHandler h, out IOp op);
  public static string Record(int pid, double seconds, string file) {
    IntPtr a = Marshal.AllocHGlobal(12); Marshal.WriteInt32(a, 0, 1); Marshal.WriteInt32(a, 4, pid); Marshal.WriteInt32(a, 8, 0);
    IntPtr p = Marshal.AllocHGlobal(24); for (int i = 0; i < 24; i++) Marshal.WriteByte(p, i, 0); Marshal.WriteInt16(p, 0, 65); Marshal.WriteInt32(p, 8, 12); Marshal.WriteIntPtr(p, 16, a);
    Done d = new Done(); IOp op; ActivateAudioInterfaceAsync("VAD\\Process_Loopback", new Guid("1CB9AD4C-DBFA-4c32-B178-C2F568A703B2"), p, d, out op);
    if (!d.E.WaitOne(10000)) return "no answer from Windows"; int hr; object o; op.GetActivateResult(out hr, out o); Marshal.ThrowExceptionForHR(hr); IAudioClient c = (IAudioClient)o;
    IntPtr f = Marshal.AllocHGlobal(18); Marshal.WriteInt16(f, 0, 1); Marshal.WriteInt16(f, 2, 2); Marshal.WriteInt32(f, 4, 48000); Marshal.WriteInt32(f, 8, 192000); Marshal.WriteInt16(f, 12, 4); Marshal.WriteInt16(f, 14, 16); Marshal.WriteInt16(f, 16, 0);
    c.Initialize(0, 0x00020000u | 0x00040000u | 0x80000000u, 2000000, 0, f, IntPtr.Zero); AutoResetEvent e = new AutoResetEvent(false); c.SetEventHandle(e.SafeWaitHandle.DangerousGetHandle());
    object s; c.GetService(new Guid("C8ADBD64-E71E-48a0-A4DE-185C395CD317"), out s); ICapture q = (ICapture)s; long want = (long)(seconds * 48000), have = 0, got = 0; int peak = 0; double first = 0;
    using (BinaryWriter w = new BinaryWriter(File.Create(file))) { byte[] head = new byte[44]; w.Write(head); double unix = (DateTime.UtcNow - DateTime.UnixEpoch).TotalSeconds; Stopwatch t = Stopwatch.StartNew(); first = unix; c.Start();
      while (have < want && t.Elapsed.TotalSeconds < seconds + 3) { e.WaitOne(100); uint n;
        while (q.GetNextPacketSize(out n) == 0 && n > 0) { IntPtr b; uint k, fl; ulong pos, qpc; if (q.GetBuffer(out b, out k, out fl, out pos, out qpc) != 0) break;
          long due = (long)(t.Elapsed.TotalSeconds * 48000) - k - 9600; if (due > have) { w.Write(new byte[(due - have) * 4]); have = due; } // nothing came for a while: silence
          byte[] m = new byte[k * 4]; if ((fl & 2) == 0) Marshal.Copy(b, m, 0, m.Length); q.ReleaseBuffer(k); w.Write(m); have += k; got += k; for (int i = 0; i + 1 < m.Length; i += 2) { int v = Math.Abs((int)BitConverter.ToInt16(m, i)); if (v > peak) peak = v; } } }
      c.Stop(); if (have < want) { w.Write(new byte[(want - have) * 4]); have = want; }
      w.Flush(); w.Seek(0, SeekOrigin.Begin); w.Write(new char[] { 'R', 'I', 'F', 'F' }); w.Write((int)(36 + have * 4)); w.Write(new char[] { 'W', 'A', 'V', 'E', 'f', 'm', 't', ' ' }); w.Write(16); w.Write((short)1); w.Write((short)2); w.Write(48000); w.Write(192000); w.Write((short)4); w.Write((short)16); w.Write(new char[] { 'd', 'a', 't', 'a' }); w.Write((int)(have * 4)); }
    return "{\"first_sample\": " + first.ToString("F3", System.Globalization.CultureInfo.InvariantCulture) + ", \"seconds\": " + (have / 48000.0).ToString("F2", System.Globalization.CultureInfo.InvariantCulture) + ", \"from_program\": " + (got / 48000.0).ToString("F2", System.Globalization.CultureInfo.InvariantCulture) + ", \"peak\": " + peak + "}"; } }
'@
[ProgSound]::Record($Id,$Seconds,$Out)
