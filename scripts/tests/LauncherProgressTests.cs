using System;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using MiStreaming.SingleFile;

internal static class LauncherProgressTests
{
    private static int checks;
    private static void Check(bool pass, string label)
    {
        if (!pass) throw new Exception(label);
        checks++;
    }

    public static int Main()
    {
        var gate = new Program.ProgressGate();
        Check(!gate.Due(0, false), "fast startup");
        Check(!gate.Due(499, true), "fast phase remains invisible");
        Check(gate.Due(500, false), "slow hash opens once eligible");
        Check(!gate.Due(549, false), "progress is throttled");
        Check(gate.Due(549, true), "new visible phase updates immediately");
        Check(!gate.Due(598, false) && gate.Due(599, false), "throttle rebased");

        const int Block = 128 * 1024;
        byte[] buffer = new byte[Block];
        foreach (int size in new[] { 0, 1, Block - 1, Block, Block + 1, 2 * Block + 138 })
        {
            var data = new byte[size];
            new Random(size).NextBytes(data);
            using (var standard = SHA256.Create())
            using (var incremental = SHA256.Create())
            using (var stream = new MemoryStream(data))
            {
                int pulses = 0;
                byte[] digest = Program.ComputeDigest(incremental, stream, buffer, () => pulses++);
                Check(standard.ComputeHash(data).SequenceEqual(digest), "complete digest " + size);
                Check(pulses == (size + Block - 1) / Block + 1, "pump per chunk, including EOF");
            }
        }
        using (var sha = SHA256.Create())
        using (var stream = new MemoryStream(new byte[4 * Block]))
        {
            bool cancelled = false;
            try
            {
                Program.ComputeDigest(sha, stream, buffer, () => { throw new OperationCanceledException(); });
            }
            catch (OperationCanceledException) { cancelled = true; }
            Check(cancelled && stream.Position == Block, "cancel at first chunk, no digest returned");
        }
        Console.WriteLine(checks + " launcher progress checks passed");
        return 0;
    }
}
