package dev.mistream.tv;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.Random;
import java.util.HashMap;
import java.util.Map;

/** Run :app:protocolTest or javac/java directly; throws on failure, no framework dependency. */
public final class ProtocolTest {
    private static final long SESSION = 0x0123456789abcdefL;
    private static int assertions;
    private static final class VideoSink implements VideoAssembler.Sink {
        final List<VideoAssembler.Frame> frames = new ArrayList<>();
        int gaps;
        @Override public void frame(VideoAssembler.Frame frame) { frames.add(frame); }
        @Override public void gap() { gaps++; }
    }
    public static void main(String[] args) {
        pictureProgress();
        crossLanguageHeader();
        fecEveryPosition();
        burstParity();
        orderedDeadlineAndRecovery();
        immediateKeyRecovery();
        pacedKeyframes();
        videoDeliveryTiming();
        sequenceWrap();
        boundAndMalformedMetadata();
        audioOrdering();
        hostileDatagrams();
        provisioningValidation();
        videoPacketLoss();
        startupBannerWaitsForSubmission();
        System.out.println("Protocol tests passed (" + assertions + " assertions)");
        ConnectionHistoryTest.run();
    }
    private static void startupBannerWaitsForSubmission() {
        StartupBanner banner = new StartupBanner();
        banner.begin(1);
        check(!banner.dismiss(1) && !banner.submitted(1), "cannot skip handshake");
        check(banner.accepted(1) && !banner.dismiss(1), "handshake alone must not hide the banner");
        check(!banner.accepted(1), "repeated acceptance does not alter startup state");
        banner.reset();
        check(!banner.submitted(1) && !banner.dismiss(1), "Back/background cancels old work");
        banner.begin(2);
        check(!banner.accepted(1) && banner.accepted(2), "old acceptance cannot affect retry");
        check(!banner.submitted(1) && !banner.dismiss(2), "old frame cannot complete retry");
        check(banner.submitted(2) && !banner.submitted(2), "first Surface submission is one-shot");
        banner.reset();
        banner.begin(3);
        check(banner.accepted(3) && banner.submitted(3), "next session has its own startup state");
        check(!banner.dismiss(2) && banner.dismiss(3), "only current grace period can hide banner");
    }

    private static void crossLanguageHeader() {
        byte[] fixture = unhex("4d535431010100010123456789abcdef102030400000000101020304050607080000000300030000aabbcc");
        Wire.Packet packet = Wire.parse(fixture, fixture.length, SESSION);
        check(packet != null && packet.kind == Wire.VIDEO && packet.key(), "Rust fixture parses");
        check(packet.id == 0x10203040L && packet.pts == 0x0102030405060708L && packet.size == 3, "network byte order");
        byte[] wrong = fixture.clone(); wrong[38] = 1;
        check(Wire.parse(wrong, wrong.length, SESSION) == null, "reserved byte rejected");
        check(Wire.parse(fixture, fixture.length, SESSION + 1) == null, "session mismatch rejected");
    }
    private static void fecEveryPosition() {
        Random random = new Random(48729);
        for (int size : new int[]{1, 1159, 1160, 1161, 2320, 54321}) {
            byte[] frame = new byte[size]; random.nextBytes(frame);
            List<byte[]> packets = packets(frame, 10, true, Wire.VIDEO);
            int count = packets.size() - 1;
            for (int missing = 0; missing < count; missing++) {
                VideoSink sink = new VideoSink(); VideoAssembler assembly = new VideoAssembler(sink);
                List<byte[]> shuffled = new ArrayList<>();
                shuffled.add(packets.get(count)); // parity-first must work, including a one-packet frame.
                for (int n = count - 1; n >= 0; n--) if (n != missing) shuffled.add(packets.get(n));
                for (byte[] datagram : shuffled) offer(assembly, datagram, 1);
                check(sink.frames.size() == 1, "one lost fragment recovered");
                check(Arrays.equals(frame, sink.frames.get(0).bytes), "FEC bytes exact, short tail handled");
                check(assembly.recovered == 1, "one recovery counted");
                for (byte[] datagram : shuffled) offer(assembly, datagram, 2);
                check(sink.frames.size() == 1, "late fragments do not replay frames");
            }
        }
        // Recovery while blocked behind another frame must not repeat XOR on duplicate packets.
        VideoSink sink = new VideoSink(); VideoAssembler assembler = new VideoAssembler(sink);
        offer(assembler, packets(new byte[]{9}, 0, true, Wire.VIDEO).get(0), 0);
        byte[] frame = new byte[2400]; random.nextBytes(frame);
        List<byte[]> ps = packets(frame, 2, false, Wire.VIDEO);
        offer(assembler, ps.get(3), 1); offer(assembler, ps.get(0), 1); offer(assembler, ps.get(2), 1);
        offer(assembler, ps.get(0), 2); offer(assembler, ps.get(3), 2);
        offer(assembler, packets(new byte[]{8}, 1, false, Wire.VIDEO).get(0), 3);
        check(sink.frames.size() == 3 && Arrays.equals(frame, sink.frames.get(2).bytes), "duplicate parity cannot corrupt blocked recovered frame");
    }
    private static void burstParity() {
        byte[] frame = new byte[Wire.PAYLOAD * 3 + 7];
        new Random(122).nextBytes(frame);
        List<byte[]> ps = packets(frame, 0, true, Wire.VIDEO);
        int count = ps.size() - 1;
        byte[] odd = new byte[Wire.PAYLOAD];
        for (int i = 1; i < count; i += 2) {
            byte[] data = ps.get(i);
            for (int n = Wire.HEADER; n < data.length; n++) odd[n - Wire.HEADER] ^= data[n];
        }
        byte[] parity = packet(odd, 0, Wire.VIDEO, Wire.KEY | Wire.PARITY, count + 1, count, frame.length);
        check(Wire.parse(parity, parity.length, SESSION).oddParity(), "odd-only parity uses index count+1");
        byte[] notKey = parity.clone();
        notKey[7] = (byte) Wire.PARITY;
        check(Wire.parse(notKey, notKey.length, SESSION).oddParity(),
                "updated TV also accepts odd parity on protected P frames");
        put16(notKey, 20, count + 2);
        check(Wire.parse(notKey, notKey.length, SESSION) == null, "invalid parity index rejected");
        ps.add(parity);
        for (int[] omitted : new int[][]{{0, 1}, {2, 3}, {1, count}, {0, count + 1},
                                         {0, 2}, {0, 1, count}, {0, 1, count + 1}}) {
            VideoSink sink = new VideoSink();
            VideoAssembler rx = new VideoAssembler(sink);
            for (int i = ps.size() - 1; i >= 0; i--) {
                final int index = i;
                if (Arrays.stream(omitted).anyMatch(n -> n == index)) continue;
                offer(rx, ps.get(i), 1);
                offer(rx, ps.get(i), 2); // reordering and duplicate parity
            }
            boolean pass = omitted.length == 2 && omitted[1] != 2;
            check(sink.frames.size() == (pass ? 1 : 0), "burst protection does not guess");
            check(rx.recovered == (pass ? 1 : 0), "recovery counted per completed frame");
            if (pass) check(Arrays.equals(frame, sink.frames.get(0).bytes), "burst repair is byte exact");
        }
    }
    private static void orderedDeadlineAndRecovery() {
        VideoSink sink = new VideoSink(); VideoAssembler assembler = new VideoAssembler(sink);
        offer(assembler, packets(new byte[]{0}, 0, true, Wire.VIDEO).get(0), 0);
        offer(assembler, packets(new byte[]{2}, 2, false, Wire.VIDEO).get(0), 1_000_000);
        check(sink.frames.size() == 1, "P frame waits for predecessor");
        assembler.tick(35_000_000);
        check(sink.gaps == 0, "deadline measured from first future arrival");
        assembler.tick(36_000_000);
        check(sink.gaps == 1, "missing whole frame expires");
        offer(assembler, packets(new byte[]{3}, 3, false, Wire.VIDEO).get(0), 37_000_000);
        check(sink.frames.size() == 1, "dependent P frame discarded after loss");
        offer(assembler, packets(new byte[]{4}, 4, true, Wire.VIDEO).get(0), 38_000_000);
        check(sink.frames.size() == 2 && sink.frames.get(1).id == 4, "next keyframe resumes");
        offer(assembler, packets(new byte[]{6}, 6, false, Wire.VIDEO).get(0), 39_000_000);
        offer(assembler, packets(new byte[]{5}, 5, false, Wire.VIDEO).get(0), 40_000_000);
        check(sink.frames.get(2).id == 5 && sink.frames.get(3).id == 6, "reordering preserves decode order");

        List<byte[]> twoLost = packets(new byte[Wire.PAYLOAD * 3], 7, false, Wire.VIDEO);
        offer(assembler, twoLost.get(0), 41_000_000); offer(assembler, twoLost.get(3), 42_000_000);
        assembler.tick(77_000_000);
        check(sink.frames.size() == 4 && sink.gaps == 2, "two losses not fabricated by XOR");
    }
    private static void sequenceWrap() {
        VideoSink sink = new VideoSink(); VideoAssembler assembler = new VideoAssembler(sink);
        offer(assembler, packets(new byte[]{1}, Wire.MASK, true, Wire.VIDEO).get(0), 0);
        offer(assembler, packets(new byte[]{2}, 0, false, Wire.VIDEO).get(0), 1);
        offer(assembler, packets(new byte[]{3}, Wire.MASK, true, Wire.VIDEO).get(0), 2);
        check(sink.frames.size() == 2 && sink.frames.get(1).id == 0, "u32 sequence wrap and old-packet rejection");
    }
    private static void immediateKeyRecovery() {
        VideoSink sink = new VideoSink(); VideoAssembler assembler = new VideoAssembler(sink);
        offer(assembler, packets(new byte[]{0}, 0, true, Wire.VIDEO).get(0), 0);
        List<byte[]> partial = packets(new byte[Wire.PAYLOAD * 3], 1, false, Wire.VIDEO);
        offer(assembler, partial.get(0), 1_000_000);
        offer(assembler, packets(new byte[]{2}, 2, false, Wire.VIDEO).get(0), 2_000_000);
        // A later dependent frame can arrive before the key frame due to UDP reordering.
        offer(assembler, packets(new byte[]{4}, 4, false, Wire.VIDEO).get(0), 3_000_000);
        byte[] key = new byte[Wire.PAYLOAD * 2]; new Random(15).nextBytes(key);
        List<byte[]> keyPackets = packets(key, 3, true, Wire.VIDEO);
        offer(assembler, keyPackets.get(0), 4_000_000);
        check(sink.frames.size() == 1 && sink.gaps == 0, "partial future key cannot skip reference dependencies");
        offer(assembler, keyPackets.get(2), 5_000_000); // single-loss FEC completes the key
        check(sink.gaps == 1 && sink.frames.size() == 3, "complete future key recovers before reorder deadline");
        check(sink.frames.get(1).id == 3 && Arrays.equals(sink.frames.get(1).bytes, key)
                && sink.frames.get(2).id == 4, "recovery skips old dependent frames and preserves the new GOP");
        check(sink.frames.get(1).receivedNs == 5_000_000, "key is delivered at completion without extra waiting");
        for (byte[] packet : partial) offer(assembler, packet, 6_000_000);
        assembler.tick(100_000_000);
        check(sink.frames.size() == 3 && sink.gaps == 1, "late skipped predecessor cannot replay or trigger another gap");

        VideoSink wrapped = new VideoSink(); VideoAssembler wrap = new VideoAssembler(wrapped);
        offer(wrap, packets(new byte[]{1}, Wire.MASK - 1, true, Wire.VIDEO).get(0), 0);
        offer(wrap, packets(new byte[]{2}, 0, true, Wire.VIDEO).get(0), 1);
        offer(wrap, packets(new byte[]{3}, Wire.MASK, false, Wire.VIDEO).get(0), 2);
        check(wrapped.gaps == 1 && wrapped.frames.size() == 2 && wrapped.frames.get(1).id == 0,
                "immediate key recovery respects unsigned sequence wrap");
    }
    private static void pacedKeyframes() {
        VideoSink sink = new VideoSink(); VideoAssembler assembler = new VideoAssembler(sink);
        byte[] bytes = new byte[Wire.PAYLOAD * 16]; new Random(9).nextBytes(bytes);
        List<byte[]> ps = packets(bytes, 0, true, Wire.VIDEO);
        for (int n = 0; n < 16; n++) {
            offer(assembler, ps.get(n), n * 8_000_000L);
            assembler.tick(n * 8_000_000L + 1_000_000L);
        }
        check(sink.frames.size() == 1 && Arrays.equals(bytes, sink.frames.get(0).bytes), "paced I-frame can serialize longer than35ms while progressing");

        VideoSink stalled = new VideoSink(); VideoAssembler blocked = new VideoAssembler(stalled);
        offer(blocked, ps.get(0), 0);
        for (int n = 1; n < 20; n++) offer(blocked, ps.get(0), n * 4_000_000L);
        check(blocked.lost > 0 && stalled.frames.isEmpty(), "duplicate packets do not extend idle budget");
        long expiredCount = blocked.lost;
        for (int n = 1; n < ps.size(); n++) offer(blocked, ps.get(n), 90_000_000L + n);
        check(stalled.frames.isEmpty() && blocked.lost == expiredCount, "late fragments cannot recreate an expired keyframe");

        VideoSink capped = new VideoSink(); VideoAssembler hard = new VideoAssembler(capped);
        List<byte[]> slow = packets(new byte[Wire.PAYLOAD * 32], 1, true, Wire.VIDEO);
        for (int n = 0; n < 27; n++) offer(hard, slow.get(n), n * 10_000_000L);
        check(hard.lost > 0 && capped.frames.isEmpty(), "progress cannot evade200ms hard cap");
    }
    private static void videoDeliveryTiming() {
        final long ms = 1_000_000L;
        long[] clock = {0};
        VideoSink sink = new VideoSink();
        VideoAssembler assembler = new VideoAssembler(sink, () -> clock[0]);
        byte[] key = new byte[3 * Wire.PAYLOAD];
        new Random(123).nextBytes(key);
        List<byte[]> parts = packets(key, Wire.MASK - 1, true, Wire.VIDEO);
        // Progress within the 35 ms idle deadline despite 43 ms from first to last.
        offer(assembler, parts.get(0), 0);
        offer(assembler, parts.get(1), 20 * ms);
        check(assembler.takeDeliveryTiming().samples == 0, "partial frame has no latency sample");
        clock[0] = 44 * ms;
        offer(assembler, parts.get(2), 43 * ms);
        VideoAssembler.DeliveryTiming sample = assembler.takeDeliveryTiming();
        check(sample.samples == 1 && sample.assemblySumNs == 44 * ms && sample.assemblyMaxNs == 44 * ms
                && sample.orderMaxNs == 0, "timing includes actual completion, not only final packet arrival");
        check(sink.frames.get(0).receivedNs == 43 * ms && Arrays.equals(key, sink.frames.get(0).bytes),
                "legacy decoder timestamp and assembled bytes unchanged");

        byte[] previous = new byte[Wire.PAYLOAD + 3], following = new byte[Wire.PAYLOAD + 7];
        new Random(231).nextBytes(previous); new Random(232).nextBytes(following);
        List<byte[]> a = packets(previous, Wire.MASK, false, Wire.VIDEO);
        List<byte[]> b = packets(following, 0, false, Wire.VIDEO);
        offer(assembler, a.get(0), 50 * ms);
        offer(assembler, b.get(2), 51 * ms); // Parity is this frame's first useful fragment.
        clock[0] = 56 * ms;
        offer(assembler, b.get(0), 55 * ms); // FEC completed the following frame.
        clock[0] = 65 * ms;
        offer(assembler, b.get(0), 65 * ms); // Duplicate.
        offer(assembler, b.get(1), 65 * ms); // Late original for the repaired fragment.
        check(assembler.takeDeliveryTiming().samples == 0, "completed P frame still waits for predecessor");
        clock[0] = 76 * ms;
        offer(assembler, a.get(1), 75 * ms);
        sample = assembler.takeDeliveryTiming();
        check(sample.samples == 2 && sample.assemblySumNs == 31 * ms && sample.assemblyMaxNs == 26 * ms,
                "FEC completion time never moves for repeats or late originals");
        check(sample.orderSumNs == 20 * ms && sample.orderMaxNs == 20 * ms,
                "complete frame delay behind missing predecessor is separate");
        check(sink.frames.size() == 3 && sink.frames.get(1).id == Wire.MASK && sink.frames.get(2).id == 0
                && Arrays.equals(previous, sink.frames.get(1).bytes)
                && Arrays.equals(following, sink.frames.get(2).bytes), "same ordered delivery and bytes across wrap");
        check(assembler.takeDeliveryTiming().samples == 0, "snapshot resets the diagnostic interval");

        offer(assembler, packets(new byte[2 * Wire.PAYLOAD], 1, false, Wire.VIDEO).get(0), 80 * ms);
        assembler.tick(115 * ms);
        check(sink.gaps == 1 && assembler.takeDeliveryTiming().samples == 0,
                "expired frame does not create a timing sample");
        clock[0] = 117 * ms;
        offer(assembler, packets(new byte[]{9}, 2, true, Wire.VIDEO).get(0), 117 * ms);
        sample = assembler.takeDeliveryTiming();
        check(sample.samples == 1 && sample.assemblySumNs == 0 && sample.orderSumNs == 0,
                "a new zero-duration sample after recovery is valid, not missing");
    }
    private static void boundAndMalformedMetadata() {
        VideoSink sink = new VideoSink(); VideoAssembler assembler = new VideoAssembler(sink);
        List<byte[]> ps = packets(new byte[2400], 0, true, Wire.VIDEO);
        offer(assembler, ps.get(0), 0);
        byte[] conflicting = ps.get(1).clone(); conflicting[31] = 1;
        offer(assembler, conflicting, 1);
        check(assembler.malformed == 1 && sink.frames.isEmpty(), "conflicting metadata cannot join assembly");
        for (int n = 1; n <= 9; n++) offer(assembler, packets(new byte[2400], n, false, Wire.VIDEO).get(0), n);
        check(sink.gaps >= 1, "assembly window bounded even before initial keyframe");
        byte[] invalidSize = ps.get(0).clone(); put32(invalidSize, 32, Wire.MAX_FRAME + 1L);
        check(Wire.parse(invalidSize, invalidSize.length, SESSION) == null, "oversize allocation prevented");
        byte[] invalidTail = ps.get(2).clone(); put16(invalidTail, 36, 1160);
        check(Wire.parse(invalidTail, invalidTail.length, SESSION) == null, "tail length strict");
    }
    private static void audioOrdering() {
        List<Integer> output = new ArrayList<>(); List<Boolean> resets = new ArrayList<>();
        AudioJitter jitter = new AudioJitter((bytes, continuity, waited) -> { output.add(bytes[0] & 255); resets.add(continuity == AudioJitter.Continuity.RESET); });
        audio(jitter, 0, 0); audio(jitter, 2, 1); audio(jitter, 1, 2);
        check(output.equals(Arrays.asList(0, 1, 2)), "audio reorder before deadline");
        audio(jitter, 4, 3_000_000); jitter.tick(13_000_000);
        check(output.equals(Arrays.asList(0, 1, 2, 4)) && resets.get(3), "audio gap advances with reset");
        audio(jitter, 3, 14_000_000); check(output.size() == 4, "late audio rejected");
        audio(jitter, 90, 15_000_000); check(output.get(4) == 90 && resets.get(4), "audio long discontinuity does not build backlog");
        byte[] badAudio = packets(new byte[960], 0, false, Wire.AUDIO).get(0); badAudio[7] = 1;
        check(Wire.parse(badAudio, badAudio.length, SESSION) == null, "audio key flag rejected");
    }
    private static void hostileDatagrams() {
        Random random = new Random(11);
        for (int n = 0; n < 2000; n++) {
            byte[] bytes = new byte[random.nextInt(1300)]; random.nextBytes(bytes);
            Wire.parse(bytes, bytes.length, SESSION);
        }
        check(true, "hostile parser inputs do not throw");
        byte[] valid = packets(new byte[1160], 0, true, Wire.VIDEO).get(0);
        byte[] tooLong = Arrays.copyOf(valid, 1201);
        check(Wire.parse(tooLong, tooLong.length, SESSION) == null, "oversize UDP packet rejected");
        byte[] flags = valid.clone(); flags[6] = 1;
        check(Wire.parse(flags, flags.length, SESSION) == null, "unknown flags rejected");
    }
    private static void provisioningValidation() {
        Map<String, Object> valid = new HashMap<>();
        valid.put("host", "192.168.1.100"); valid.put("port", 47990);
        valid.put("token", "0123456789abcdef0123456789abcdef");
        valid.put("width", 2560); valid.put("height", 1440); valid.put("bitrate_mbps", 30);
        valid.put("audio", true); valid.put("autostart", true);
        Provisioning result = Provisioning.validate(valid);
        check(result.autostart && result.audio && result.bitrateIndex == 0 && result.width == 2560, "complete typed provisioning accepted");
        check(result.statsVisible && result.statsCorner.equals("top-left"), "old desktop config receives default overlay options");
        for (String corner : Provisioning.STATS_CORNERS) {
            Map<String, Object> overlay = new HashMap<>(valid); overlay.put("statsVisible", false); overlay.put("statsCorner", corner);
            Provisioning configured = Provisioning.validate(overlay);
            check(!configured.statsVisible && configured.statsCorner.equals(corner), "all overlay corners and hidden mode accepted");
        }
        Map<String, Object> manual = new HashMap<>(valid); manual.put("autostart", false); manual.put("host", "fd00::1");
        check(!Provisioning.validate(manual).autostart, "numeric IPv6 and explicit no-autostart accepted");
        for (String key : Provisioning.KEYS) {
            if (key.equals("statsVisible") || key.equals("statsCorner")) continue;
            Map<String, Object> missing = new HashMap<>(valid); missing.remove(key);
            provisioningRejected(missing, "every provisioning field is required");
        }
        for (Object[] change : new Object[][]{
                {"host", "https://192.168.1.100"}, {"host", "example.com"}, {"host", "999.1.1.1"},
                {"host", "1.2.3.4;reboot"}, {"host", "0.0.0.0"}, {"port", "47990"}, {"port", 0},
                {"port", 65536}, {"token", "short"}, {"token", "0123456789abcdef0123456789abcde;"},
                {"width", 3840}, {"height", 1080}, {"bitrate_mbps", 1000}, {"audio", "true"}, {"autostart", 1},
                {"statsVisible", "true"}, {"statsVisible", null}, {"statsCorner", "center"}, {"statsCorner", 1}, {"statsCorner", null}}) {
            Map<String, Object> altered = new HashMap<>(valid); altered.put((String) change[0], change[1]);
            provisioningRejected(altered, "malformed provisioning must never autostart");
        }
    }
    private static void videoPacketLoss() {
        VideoPacketStats stats = new VideoPacketStats();
        List<byte[]> ps = packets(new byte[Wire.PAYLOAD * 3], 10, true, Wire.VIDEO);
        packetStat(stats, ps.get(3), 0); // parity establishes expected count, but isn't received data
        packetStat(stats, ps.get(0), 1); packetStat(stats, ps.get(0), 2);
        packetStat(stats, ps.get(2), 3);
        stats.tick(VideoPacketStats.WINDOW_NS - 1);
        check(stats.snapshot().expected == 0, "loss waits for reordering deadline");
        stats.tick(VideoPacketStats.WINDOW_NS);
        check(stats.snapshot().expected == 3 && stats.snapshot().missing == 1, "duplicates/parity do not hide one pre-FEC loss");
        check(Math.abs(stats.snapshot().lossPercent() - 100.0 / 3) < 0.001, "correct loss percentage denominator");
        packetStat(stats, ps.get(1), VideoPacketStats.WINDOW_NS + 1);
        stats.tick(VideoPacketStats.WINDOW_NS * 2);
        check(stats.snapshot().expected == 3, "late packets cannot recreate counted frame");

        ps = packets(new byte[Wire.PAYLOAD * 2], 11, false, Wire.VIDEO);
        packetStat(stats, ps.get(1), VideoPacketStats.WINDOW_NS * 2);
        packetStat(stats, ps.get(0), VideoPacketStats.WINDOW_NS * 2 + 200_000_000L);
        stats.tick(VideoPacketStats.WINDOW_NS * 3);
        check(stats.snapshot().expected == 5 && stats.snapshot().missing == 1, "reordering before deadline is not counted as loss");

        VideoPacketStats wrapped = new VideoPacketStats();
        packetStat(wrapped, packets(new byte[]{1}, Wire.MASK, true, Wire.VIDEO).get(0), 0);
        packetStat(wrapped, packets(new byte[]{2}, 0, false, Wire.VIDEO).get(0), 1);
        wrapped.tick(VideoPacketStats.WINDOW_NS + 1);
        check(wrapped.snapshot().expected == 2 && wrapped.snapshot().missing == 0, "stats support sequence wrap");
        for (int n = 1; n < 100; n++) packetStat(wrapped, packets(new byte[]{2}, n, false, Wire.VIDEO).get(1), n + 1);
        wrapped.tick(VideoPacketStats.WINDOW_NS * 2);
        check(wrapped.snapshot().expected == 101 && wrapped.snapshot().missing == 99, "bounded window finalizes each frame once");
        packetStat(wrapped, packets(new byte[]{1}, Wire.MASK, true, Wire.VIDEO).get(0), VideoPacketStats.WINDOW_NS * 3);
        check(wrapped.snapshot().expected == 101, "old duplicate outside window ignored");
        packetStat(wrapped, packets(new byte[960], 100, false, Wire.AUDIO).get(0), VideoPacketStats.WINDOW_NS * 3);
        check(wrapped.snapshot().expected == 101, "audio excluded from video loss denominator");
    }
    private static void packetStat(VideoPacketStats stats, byte[] bytes, long now) {
        stats.offer(Wire.parse(bytes, bytes.length, SESSION), now);
    }
    private static void provisioningRejected(Map<String, Object> values, String message) {
        boolean rejected = false;
        try { Provisioning.validate(values); } catch (IllegalArgumentException expected) { rejected = true; }
        check(rejected, message);
    }
    private static void audio(AudioJitter jitter, long id, long now) {
        byte[] data = new byte[960]; data[0] = (byte) id;
        byte[] packet = packets(data, id, false, Wire.AUDIO).get(0);
        jitter.offer(Wire.parse(packet, packet.length, SESSION), now);
    }
    private static void offer(VideoAssembler assembler, byte[] bytes, long now) {
        Wire.Packet packet = Wire.parse(bytes, bytes.length, SESSION);
        check(packet != null, "test packet is valid"); assembler.offer(packet, now);
    }
    private static List<byte[]> packets(byte[] data, long id, boolean key, int kind) {
        int count = (data.length + Wire.PAYLOAD - 1) / Wire.PAYLOAD;
        List<byte[]> packets = new ArrayList<>(); byte[] parity = new byte[Wire.PAYLOAD];
        for (int index = 0; index < count; index++) {
            int length = Math.min(Wire.PAYLOAD, data.length - index * Wire.PAYLOAD);
            byte[] payload = Arrays.copyOfRange(data, index * Wire.PAYLOAD, index * Wire.PAYLOAD + length);
            for (int j = 0; j < length; j++) parity[j] ^= payload[j];
            packets.add(packet(payload, id, kind, key ? Wire.KEY : 0, index, count, data.length));
        }
        if (kind == Wire.VIDEO) packets.add(packet(parity, id, kind, (key ? Wire.KEY : 0) | Wire.PARITY, count, count, data.length));
        return packets;
    }
    private static byte[] packet(byte[] data, long id, int kind, int flags, int index, int count, int size) {
        byte[] bytes = new byte[Wire.HEADER + data.length];
        bytes[0] = 'M'; bytes[1] = 'S'; bytes[2] = 'T'; bytes[3] = '1'; bytes[4] = 1; bytes[5] = (byte) kind;
        put16(bytes, 6, flags); put64(bytes, 8, SESSION); put32(bytes, 16, id); put16(bytes, 20, index); put16(bytes, 22, count);
        put64(bytes, 24, id); put32(bytes, 32, size); put16(bytes, 36, data.length);
        System.arraycopy(data, 0, bytes, Wire.HEADER, data.length); return bytes;
    }
    private static void put16(byte[] b, int o, int v) { b[o] = (byte) (v >>> 8); b[o + 1] = (byte) v; }
    private static void put32(byte[] b, int o, long v) { put16(b, o, (int) (v >>> 16)); put16(b, o + 2, (int) v); }
    private static void put64(byte[] b, int o, long v) { put32(b, o, v >>> 32); put32(b, o + 4, v); }
    private static byte[] unhex(String value) {
        byte[] bytes = new byte[value.length() / 2];
        for (int i = 0; i < bytes.length; i++) bytes[i] = (byte) Integer.parseInt(value.substring(i * 2, i * 2 + 2), 16);
        return bytes;
    }
    private static void check(boolean condition, String message) { assertions++; if (!condition) throw new AssertionError(message); }
    private static void pictureProgress() {
        long first = -1_000_000_000L;  // nanoTime is allowed to be negative.
        long threshold = VideoProgress.STALL_NS;
        long cutoff = first + threshold;
        VideoProgress video = new VideoProgress();
        check(video.stall(cutoff, VideoProgress.NEVER) == VideoProgress.Stall.NONE, "startup cannot stall");
        video.packet(first);
        video.assembled(first);
        check(video.stall(cutoff - 1, first) == VideoProgress.Stall.NONE, "short gap does not warn");
        check(video.stall(cutoff, first) == VideoProgress.Stall.NO_VIDEO, "no recent valid video at threshold");

        video.packet(cutoff);
        check(video.stall(cutoff, first) == VideoProgress.Stall.NO_ASSEMBLED_FRAME, "incomplete video does not recover a stall");
        video.assembled(cutoff);
        check(video.stall(cutoff, first) == VideoProgress.Stall.NO_SURFACE_SUBMISSION, "assembled frames without release");
        check(video.stall(cutoff, cutoff) == VideoProgress.Stall.NONE, "next successful release immediately clears state");
        check(video.stall(cutoff, cutoff + 1) == VideoProgress.Stall.NONE, "racing newer timestamp is recent");
        check(video.stall(cutoff, VideoProgress.NEVER) == VideoProgress.Stall.NONE, "canceled session cannot show old warning");
        check(new VideoProgress().stall(cutoff + threshold, VideoProgress.NEVER) == VideoProgress.Stall.NONE, "new session is not stalled");

        long last = cutoff;
        for (int tick = 1; tick <= 30; tick++) {
            long now = cutoff + tick * 200_000_000L;
            check(video.stall(now, last) == VideoProgress.Stall.NONE, "steady 5 fps is slow, not frozen");
            last = now;
        }
        for (int tick = 1; tick <= 12; tick++) {
            long now = cutoff + tick * 250_000_000L;
            check(video.stall(now, now - 250_000_000L) == VideoProgress.Stall.NONE, "250 ms refresh cadence stays quiet");
        }
        long beforeWrap = Long.MAX_VALUE - 100;
        check(video.stall(beforeWrap + 200, beforeWrap) == VideoProgress.Stall.NONE, "monotonic wrap still measures short duration");
    }
}
