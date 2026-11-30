// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from AudioCaps v1.0.0 (commit 24ef6cd) examples/dotnet/Probe.cs: display queries instead
// of audio ones.
// DisplayCaps from .NET with P/Invoke (no binding package; bundle libdisplaycaps.so.1 with the app).
// Uses the watch's thread mode: the callback runs on the library's event thread.
using System;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

static class Native
{
    const string Lib = "displaycaps";

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    public delegate void WatchCallback(IntPtr user, IntPtr snapshot, IntPtr diffJson);

    [DllImport(Lib)] public static extern uint dc_abi_version();
    [DllImport(Lib)] public static extern IntPtr dc_schema_version();
    [DllImport(Lib)] public static extern IntPtr dc_last_error();
    [DllImport(Lib)] public static extern void dc_string_free(IntPtr s);
    [DllImport(Lib)] public static extern IntPtr dc_context_new();
    [DllImport(Lib)] public static extern IntPtr dc_context_new_fixture(byte[] dir);
    [DllImport(Lib)] public static extern void dc_context_free(IntPtr ctx);
    [DllImport(Lib)] public static extern IntPtr dc_probe(IntPtr ctx, byte[] scope, byte[] options);
    [DllImport(Lib)] public static extern void dc_snapshot_free(IntPtr snap);
    [DllImport(Lib)] public static extern ulong dc_snapshot_generation(IntPtr snap);
    [DllImport(Lib)] public static extern UIntPtr dc_snapshot_endpoint_count(IntPtr snap);
    [DllImport(Lib)] public static extern IntPtr dc_snapshot_endpoint_id(IntPtr snap, UIntPtr index);
    [DllImport(Lib)] public static extern IntPtr dc_snapshot_findings_json(IntPtr snap);
    [DllImport(Lib)] public static extern IntPtr dc_snapshot_can_show(IntPtr snap, IntPtr id, byte[] path, byte[] content);
    [DllImport(Lib)] public static extern IntPtr dc_snapshot_best_mode(IntPtr snap, IntPtr id, byte[] path, byte[] content);
    [DllImport(Lib)] public static extern IntPtr dc_watch_new(IntPtr ctx, byte[] scope, byte[] options, uint mode, WatchCallback cb, IntPtr user);
    [DllImport(Lib)] public static extern void dc_watch_free(IntPtr w);

    public const uint DC_WATCH_THREAD = 1;

    public static byte[] Utf8(string s) => s == null ? null : Encoding.UTF8.GetBytes(s + "\0");

    public static string Str(IntPtr p)
    {
        if (p == IntPtr.Zero) return null;
        int n = 0;
        while (Marshal.ReadByte(p, n) != 0) n++;
        var b = new byte[n];
        Marshal.Copy(p, b, 0, n);
        return Encoding.UTF8.GetString(b);
    }

    public static int Len(IntPtr p) { int n = 0; while (Marshal.ReadByte(p, n) != 0) n++; return n; }

    /// Copies an owned string and frees it; on NULL, the library's error message.
    public static string Take(IntPtr p)
    {
        if (p == IntPtr.Zero) return Str(dc_last_error());
        try { return Str(p); } finally { dc_string_free(p); }
    }
}

static class Program
{
    // null first: the endpoint's preferred path.
    static readonly string[] Paths = { null, "wayland_color_managed", "wayland", "x11", "direct_kms" };
    const string Film = "{\"codec\":\"hevc\",\"bit_depth\":10,\"width\":3840,\"height\":2160,\"frame_rate_millihz\":23976,\"hdr\":\"hdr10\"}";

    static IntPtr Check(IntPtr h, string what)
    {
        if (h == IntPtr.Zero) throw new Exception(what + ": " + Native.Str(Native.dc_last_error()));
        return h;
    }

    static int Main(string[] args)
    {
        var stdout = new System.IO.StreamWriter(Console.OpenStandardOutput(), new UTF8Encoding(false)) { AutoFlush = true, NewLine = "\n" };
        Console.SetOut(stdout);
        Console.WriteLine($"abi {Native.dc_abi_version()}\nschema {Native.Str(Native.dc_schema_version())}");
        IntPtr ctx = Check(args.Length > 0 ? Native.dc_context_new_fixture(Native.Utf8(args[0])) : Native.dc_context_new(), "context");
        byte[] options = Native.Utf8("{\"deadline_ms\":0}");
        byte[] film = Native.Utf8(Film);
        IntPtr snap = Check(Native.dc_probe(ctx, null, options), "probe");
        ulong n = (ulong)Native.dc_snapshot_endpoint_count(snap);
        Console.WriteLine($"generation {Native.dc_snapshot_generation(snap)}\nendpoints {n}");
        for (ulong i = 0; i < n; i++)
        {
            IntPtr id = Native.dc_snapshot_endpoint_id(snap, (UIntPtr)i);
            string ids = Native.Str(id);
            foreach (var path in Paths)
                Console.WriteLine($"{ids} can_show {path ?? "preferred"} {Native.Take(Native.dc_snapshot_can_show(snap, id, Native.Utf8(path), film))}");
            Console.WriteLine($"{ids} best_mode {Native.Take(Native.dc_snapshot_best_mode(snap, id, null, film))}");
        }
        Console.WriteLine($"findings_bytes {Encoding.UTF8.GetByteCount(Native.Take(Native.dc_snapshot_findings_json(snap)))}");
        Native.dc_snapshot_free(snap);

        using (var got = new ManualResetEventSlim())
        {
            // Keep the delegate alive while the watch runs.
            Native.WatchCallback cb = (user, s, diff) =>
            {
                Console.WriteLine($"watch generation {Native.dc_snapshot_generation(s)} endpoints {(ulong)Native.dc_snapshot_endpoint_count(s)} diff_bytes {Native.Len(diff)}");
                got.Set();
            };
            IntPtr w = Check(Native.dc_watch_new(ctx, null, options, Native.DC_WATCH_THREAD, cb, IntPtr.Zero), "watch");
            got.Wait(TimeSpan.FromSeconds(10));
            Native.dc_watch_free(w);
            GC.KeepAlive(cb);
        }
        Native.dc_context_free(ctx);
        return 0;
    }
}
