// Standalone, temporary source stimulus for measuring the streaming pipeline.
// No screen capture or input injection. The timestamp marks the start of our
// paint, not Windows scanout; optical panel latency requires an external camera.
using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows.Forms;

namespace MiStreaming.Diagnostics
{
    public sealed class LatencyPattern : Form
    {
        private readonly StreamWriter log;
        private readonly string stopFile;
        private readonly double seconds;
        private readonly int targetFps;
        private readonly long started = Stopwatch.GetTimestamp();
        private readonly Font titleFont = new Font("Segoe UI", 28, FontStyle.Bold);
        private readonly Font clockFont = new Font("Consolas", 40, FontStyle.Bold);
        private readonly Font helpFont = new Font("Segoe UI", 16);
        private readonly System.Windows.Forms.Timer lifetime = new System.Windows.Forms.Timer();
        private static readonly Brush[] Swatches = { Brushes.Black, Brushes.White, Brushes.Red, Brushes.Lime,
            Brushes.Blue, Brushes.Cyan, Brushes.Magenta, Brushes.Yellow };
        private readonly uint[] gamepadButtons = new uint[4];
        private Thread clockThread;
        private volatile bool closing;
        private int repaintPending;
        private bool inputBright, spaceHeld, enterHeld;
        private long frame, inputSequence, lastInputTicks;
        private string lastInputSource = "none";

        private const uint TimerModifyAndSynchronize = 0x00100002;
        private const uint HighResolution = 0x00000002;

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern IntPtr CreateWaitableTimerExW(IntPtr attributes, string name, uint flags, uint access);
        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool SetWaitableTimer(IntPtr timer, ref long dueTime, int period,
            IntPtr completion, IntPtr argument, bool resume);
        [DllImport("kernel32.dll")]
        private static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
        [DllImport("kernel32.dll")]
        private static extern bool CloseHandle(IntPtr handle);
        [DllImport("user32.dll")]
        private static extern bool SetProcessDpiAwarenessContext(IntPtr context);
        [DllImport("user32.dll")]
        private static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
        [DllImport("xinput1_4.dll")]
        private static extern uint XInputGetState(uint index, out XInputState state);

        [StructLayout(LayoutKind.Sequential)]
        private struct XInputState
        {
            public uint packet;
            public ushort buttons;
            public byte leftTrigger, rightTrigger;
            public short leftX, leftY, rightX, rightY;
        }

        private LatencyPattern(Rectangle bounds, double duration, int fps, string csvPath, string stopPath)
        {
            seconds = duration;
            targetFps = fps;
            stopFile = stopPath;
            Directory.CreateDirectory(Path.GetDirectoryName(csvPath));
            log = new StreamWriter(new FileStream(csvPath, FileMode.CreateNew, FileAccess.Write, FileShare.Read));
            log.AutoFlush = true;
            log.WriteLine("frame,qpc_ticks,qpc_us,paint_end_qpc_us,input_sequence,input_qpc_us,input_source,bright,width,height,qpc_frequency");
            Text = "Mi Streaming latency test - ESC to close";
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.Manual;
            AutoScaleMode = AutoScaleMode.None;
            Bounds = bounds;
            TopMost = true;
            KeyPreview = true;
            DoubleBuffered = true;
            SetStyle(ControlStyles.AllPaintingInWmPaint | ControlStyles.UserPaint
                | ControlStyles.OptimizedDoubleBuffer | ControlStyles.ResizeRedraw, true);
            lifetime.Interval = 100;
            lifetime.Tick += delegate
            {
                if ((Stopwatch.GetTimestamp() - started) / (double)Stopwatch.Frequency >= seconds
                    || File.Exists(stopFile)) Close();
            };
        }

        // Same integer conversion should be used for host-side QPC observations.
        public static ulong QpcMicroseconds(long ticks)
        {
            ulong value = (ulong)ticks, frequency = (ulong)Stopwatch.Frequency;
            return (value / frequency) * 1000000UL + (value % frequency) * 1000000UL / frequency;
        }

        // Six timestamp bytes, big endian, CRC-16/CCITT-FALSE: init FFFF, poly
        // 1021, no reflection and no final XOR. Bit 63 is timestamp bit 47.
        public static ushort TimestampCrc(ulong stamp)
        {
            ushort crc = 0xffff;
            for (int n = 5; n >= 0; n--)
            {
                crc ^= (ushort)(((stamp >> (n * 8)) & 255UL) << 8);
                for (int bit = 0; bit < 8; bit++)
                    crc = (ushort)((crc & 0x8000) != 0 ? (crc << 1) ^ 0x1021 : crc << 1);
            }
            return crc;
        }

        protected override void OnShown(EventArgs e)
        {
            base.OnShown(e);
            Activate();
            lifetime.Start();
            clockThread = new Thread(ClockLoop);
            clockThread.IsBackground = true;
            clockThread.Name = "mi-latency-stimulus-clock";
            clockThread.Start();
        }

        private void ClockLoop()
        {
            IntPtr timer = CreateWaitableTimerExW(IntPtr.Zero, null, HighResolution, TimerModifyAndSynchronize);
            bool gamepadsAvailable = true;
            long step = Math.Max(1, Stopwatch.Frequency / targetFps);
            long next = Stopwatch.GetTimestamp();
            try
            {
                while (!closing)
                {
                    long now = Stopwatch.GetTimestamp();
                    bool pressed = false;
                    if (gamepadsAvailable)
                    {
                        try
                        {
                            for (uint n = 0; n < 4; n++)
                            {
                                XInputState state;
                                // A/B/X/Y or Start; no synthetic input is generated.
                                uint buttons = XInputGetState(n, out state) == 0 ? (uint)state.buttons & 0xf010U : 0U;
                                if ((buttons & ~gamepadButtons[n]) != 0) pressed = true;
                                gamepadButtons[n] = buttons;
                            }
                        }
                        catch (DllNotFoundException) { gamepadsAvailable = false; }
                        catch (EntryPointNotFoundException) { gamepadsAvailable = false; }
                    }
                    if (pressed)
                    {
                        long inputAt = now;
                        try { BeginInvoke((Action)delegate { if (!closing) Trigger(inputAt, "xinput"); }); }
                        catch (InvalidOperationException) { break; }
                    }
                    if (Interlocked.CompareExchange(ref repaintPending, 1, 0) == 0)
                    {
                        try
                        {
                            BeginInvoke((Action)delegate
                            {
                                try { if (!closing) { Invalidate(); Update(); } }
                                finally { Interlocked.Exchange(ref repaintPending, 0); }
                            });
                        }
                        catch (InvalidOperationException) { break; }
                    }
                    next += step;
                    now = Stopwatch.GetTimestamp();
                    // Do not catch up by flooding the UI after a debugger/desktop stall.
                    if (next <= now) next = now + step;
                    long remaining = next - now;
                    long due = -Math.Max(1L, (long)(remaining * (10000000.0 / Stopwatch.Frequency)));
                    if (timer != IntPtr.Zero && SetWaitableTimer(timer, ref due, 0, IntPtr.Zero, IntPtr.Zero, false))
                        WaitForSingleObject(timer, 100);
                    else
                        Thread.Sleep(Math.Max(1, (int)Math.Ceiling(remaining * 1000.0 / Stopwatch.Frequency)));
                }
            }
            finally { if (timer != IntPtr.Zero) CloseHandle(timer); }
        }

        private void Trigger(long ticks, string source)
        {
            inputBright = !inputBright;
            inputSequence++;
            lastInputTicks = ticks;
            lastInputSource = source;
            Invalidate();
            Update();
        }

        protected override void OnKeyDown(KeyEventArgs e)
        {
            if (e.KeyCode == Keys.Escape) { Close(); e.Handled = true; return; }
            if (e.KeyCode == Keys.Space)
            {
                if (!spaceHeld) Trigger(Stopwatch.GetTimestamp(), "space");
                spaceHeld = true;
                e.Handled = e.SuppressKeyPress = true;
            }
            if (e.KeyCode == Keys.Enter)
            {
                if (!enterHeld) Trigger(Stopwatch.GetTimestamp(), "enter");
                enterHeld = true;
                e.Handled = e.SuppressKeyPress = true;
            }
            base.OnKeyDown(e);
        }

        protected override void OnKeyUp(KeyEventArgs e)
        {
            if (e.KeyCode == Keys.Space) spaceHeld = false;
            if (e.KeyCode == Keys.Enter) enterHeld = false;
            base.OnKeyUp(e);
        }

        protected override void OnPaintBackground(PaintEventArgs e) { }

        protected override void OnPaint(PaintEventArgs e)
        {
            long ticks = Stopwatch.GetTimestamp();
            ulong fullStamp = QpcMicroseconds(ticks);
            ulong stamp = fullStamp & 0xffffffffffffUL;
            ulong word = (stamp << 16) | TimestampCrc(stamp);
            Graphics g = e.Graphics;
            g.SmoothingMode = SmoothingMode.None;
            g.Clear(inputBright ? Color.White : Color.FromArgb(8, 12, 16));
            Brush ink = inputBright ? Brushes.Black : Brushes.White;
            int w = ClientSize.Width, h = ClientSize.Height;
            using (StringFormat centered = new StringFormat())
            {
                centered.Alignment = StringAlignment.Center;
                centered.LineAlignment = StringAlignment.Center;
                g.DrawString("MI STREAMING / LATENCY TEST", titleFont, ink,
                    new RectangleF(w * .05f, h * .08f, w * .9f, h * .09f), centered);
                g.DrawString(fullStamp.ToString(CultureInfo.InvariantCulture) + " us", clockFont, ink,
                    new RectangleF(w * .05f, h * .23f, w * .9f, h * .12f), centered);
                g.DrawString("SOURCE PAINT QPC - NOT A LATENCY RESULT", helpFont, ink,
                    new RectangleF(w * .05f, h * .35f, w * .9f, h * .055f), centered);
                g.DrawString("INPUT " + inputSequence.ToString("D4", CultureInfo.InvariantCulture), clockFont, ink,
                    new RectangleF(w * .05f, h * .74f, w * .9f, h * .1f), centered);
                g.DrawString("SPACE / ENTER / GAMEPAD A: FLASH     ESC: EXIT", helpFont, ink,
                    new RectangleF(w * .05f, h * .87f, w * .9f, h * .06f), centered);
                g.DrawString("For optical testing: film the physical button and TV together.", helpFont, ink,
                    new RectangleF(w * .05f, h * .93f, w * .9f, h * .04f), centered);
            }
            // Uniform patches for sampling decoded YUV, independent of text/flash.
            for (int i = 0; i < Swatches.Length; i++)
            {
                int left = (int)Math.Floor(w * (.10 + .10 * i));
                int right = (int)Math.Floor(w * (.10 + .10 * (i + 1)));
                g.FillRectangle(Swatches[i], left, (int)Math.Floor(h * .185),
                    right - left, (int)Math.Floor(h * .035));
            }
            int top = (int)Math.Floor(h * .45), bottom = (int)Math.Floor(h * .55);
            int inverseTop = (int)Math.Floor(h * .58), inverseBottom = (int)Math.Floor(h * .68);
            for (int bit = 0; bit < 64; bit++)
            {
                int left = (int)Math.Floor(w * (.10 + .80 * bit / 64));
                int right = (int)Math.Floor(w * (.10 + .80 * (bit + 1) / 64));
                bool one = ((word >> (63 - bit)) & 1UL) != 0;
                g.FillRectangle(one ? Brushes.White : Brushes.Black, left, top, right - left, bottom - top);
                g.FillRectangle(one ? Brushes.Black : Brushes.White, left, inverseTop, right - left, inverseBottom - inverseTop);
            }
            // Fixed anchors outside the encoded range, used to detect unexpected cropping.
            Marker(g, w, h, .05, .45, Brushes.Magenta);
            Marker(g, w, h, .93, .45, Brushes.Cyan);
            Marker(g, w, h, .05, .58, Brushes.Cyan);
            Marker(g, w, h, .93, .58, Brushes.Magenta);
            long end = Stopwatch.GetTimestamp();
            log.WriteLine(string.Join(",", new string[] {
                (frame++).ToString(CultureInfo.InvariantCulture), ticks.ToString(CultureInfo.InvariantCulture),
                fullStamp.ToString(CultureInfo.InvariantCulture), QpcMicroseconds(end).ToString(CultureInfo.InvariantCulture),
                inputSequence.ToString(CultureInfo.InvariantCulture), lastInputTicks == 0 ? "0" : QpcMicroseconds(lastInputTicks).ToString(CultureInfo.InvariantCulture),
                lastInputSource, inputBright ? "1" : "0", w.ToString(CultureInfo.InvariantCulture), h.ToString(CultureInfo.InvariantCulture),
                Stopwatch.Frequency.ToString(CultureInfo.InvariantCulture) }));
        }

        private static void Marker(Graphics g, int w, int h, double x, double y, Brush color)
        {
            g.FillRectangle(color, (int)Math.Floor(w * x), (int)Math.Floor(h * y),
                (int)Math.Floor(w * .02), (int)Math.Floor(h * .10));
        }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            closing = true;
            lifetime.Stop();
            if (clockThread != null) clockThread.Join(200);
            base.OnFormClosing(e);
        }

        protected override void Dispose(bool disposing)
        {
            if (disposing)
            {
                closing = true;
                lifetime.Dispose();
                log.Dispose();
                titleFont.Dispose(); clockFont.Dispose(); helpFont.Dispose();
            }
            base.Dispose(disposing);
        }

        public static void Run(int monitor, double duration, int fps, string csvPath, string stopPath)
        {
            try { SetProcessDpiAwarenessContext(new IntPtr(-4)); } catch (EntryPointNotFoundException) { }
            try { SetThreadDpiAwarenessContext(new IntPtr(-4)); } catch (EntryPointNotFoundException) { }
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            Screen[] screens = Screen.AllScreens;
            if (monitor < 0 || monitor >= screens.Length) throw new ArgumentOutOfRangeException("monitor");
            if (File.Exists(stopPath)) throw new IOException("Stop file already exists; choose a fresh stop-file path.");
            Console.WriteLine("Display: " + screens[monitor].DeviceName + " " + screens[monitor].Bounds);
            Console.WriteLine("QPC frequency: " + Stopwatch.Frequency + "; CSV: " + csvPath);
            using (LatencyPattern form = new LatencyPattern(screens[monitor].Bounds, duration, fps, csvPath, stopPath))
                Application.Run(form);
        }
    }
}
