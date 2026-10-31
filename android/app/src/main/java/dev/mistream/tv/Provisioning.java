package dev.mistream.tv;

import java.net.Inet6Address;
import java.net.InetAddress;
import java.util.Map;

/** Strict primitive-only configuration accepted from an explicit ADB activity launch. */
final class Provisioning {
    static final String[] KEYS = {"host", "port", "token", "width", "height", "bitrate_mbps", "audio", "autostart", "statsVisible", "statsCorner"};
    static final String[] STATS_CORNERS = {"top-left", "top-right", "bottom-left", "bottom-right"};
    final String host, token, statsCorner;
    final int port, width, height, bitrateIndex;
    final boolean audio, autostart, statsVisible;

    private Provisioning(String host, int port, String token, int width, int height, int bitrateIndex, boolean audio, boolean autostart, boolean statsVisible, String statsCorner) {
        this.host = host; this.port = port; this.token = token; this.width = width; this.height = height;
        this.bitrateIndex = bitrateIndex; this.audio = audio; this.autostart = autostart;
        this.statsVisible = statsVisible; this.statsCorner = statsCorner;
    }

    static Provisioning validate(Map<String, Object> values) {
        String host = string(values, "host"), token = string(values, "token");
        int port = integer(values, "port"), width = integer(values, "width"), height = integer(values, "height");
        int bitrate = integer(values, "bitrate_mbps");
        boolean audio = bool(values, "audio"), autostart = bool(values, "autostart");
        boolean statsVisible = values.containsKey("statsVisible") ? bool(values, "statsVisible") : true;
        String statsCorner = values.containsKey("statsCorner") ? string(values, "statsCorner") : STATS_CORNERS[0];
        if (cornerIndex(statsCorner) < 0) throw new IllegalArgumentException("电脑配置中的推流信息位置无效");
        if (!numericAddress(host)) throw new IllegalArgumentException("电脑配置中的 host 必须为有效数字 IP 地址");
        if (port < 1 || port > 65535) throw new IllegalArgumentException("电脑配置中的端口无效");
        if (!token.matches("[0-9a-fA-F]{32}")) throw new IllegalArgumentException("电脑配置中的配对口令必须为 32 位十六进制");
        if (!((width == 2560 && height == 1440) || (width == 1920 && height == 1080)))
            throw new IllegalArgumentException("电脑配置只支持 1440p60 或 1080p60");
        int[] rates = {30, 20, 40, 50};
        int index = -1;
        for (int n = 0; n < rates.length; n++) if (rates[n] == bitrate) index = n;
        if (index < 0) throw new IllegalArgumentException("电脑配置中的码率必须为 20 / 30 / 40 / 50 Mbps");
        return new Provisioning(host, port, token, width, height, index, audio, autostart, statsVisible, statsCorner);
    }

    static int cornerIndex(String corner) {
        for (int n = 0; n < STATS_CORNERS.length; n++) if (STATS_CORNERS[n].equals(corner)) return n;
        return -1;
    }

    private static String string(Map<String, Object> values, String key) {
        Object value = values.get(key);
        if (!(value instanceof String)) throw new IllegalArgumentException("电脑配置缺少有效字段: " + key);
        return (String) value;
    }
    private static int integer(Map<String, Object> values, String key) {
        Object value = values.get(key);
        if (!(value instanceof Integer)) throw new IllegalArgumentException("电脑配置缺少有效整数字段: " + key);
        return (Integer) value;
    }
    private static boolean bool(Map<String, Object> values, String key) {
        Object value = values.get(key);
        if (!(value instanceof Boolean)) throw new IllegalArgumentException("电脑配置缺少有效开关字段: " + key);
        return (Boolean) value;
    }
    private static boolean numericAddress(String value) {
        if (value.length() > 45 || value.length() < 3) return false;
        if (value.contains(":")) {
            if (!value.matches("[0-9a-fA-F:.]+")) return false;
            try { return InetAddress.getByName(value) instanceof Inet6Address; }
            catch (Exception ex) { return false; }
        }
        if (!value.matches("[0-9.]+")) return false;
        String[] parts = value.split("\\.", -1);
        if (parts.length != 4) return false;
        for (String part : parts) {
            if (part.isEmpty() || part.length() > 3) return false;
            int number = Integer.parseInt(part);
            if (number > 255) return false;
        }
        return !value.equals("0.0.0.0") && !value.equals("255.255.255.255");
    }
}
