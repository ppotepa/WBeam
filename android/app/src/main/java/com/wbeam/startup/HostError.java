package com.wbeam.startup;

import org.json.JSONException;
import org.json.JSONObject;

import java.util.Locale;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** Turns the daemon's last_error into a sentence for people. */
public final class HostError {
    /** The one reason that is the app's own wording, so the app can say it in its language. */
    public static final String NO_PICTURE_IN_TIME = "The computer did not send a picture in time.";
    private static final int MAX_LENGTH = 200;
    private static final Pattern ANSI_COLOR = Pattern.compile("\u001B\\[[0-9;]*[A-Za-z]");
    /** Timestamp, level and module of a log line. */
    private static final Pattern LOG_PREFIX = Pattern.compile(
            "^\\d{4}-\\d{2}-\\d{2}[T ]\\S+\\s+(?:(?:TRACE|DEBUG|INFO|WARN|ERROR)\\s+(?:[\\w:.-]+:\\s+)?)?");
    private static final Pattern DAEMON_PREFIX = Pattern.compile(
            "^(?:\\[[^\\]]{1,32}\\]"
                    + "|(?:error|fatal)\\s*:"
                    + "|gave up after \\d+ automatic restarts;"
                    + "|stream start aborted \\(code=-?\\d+\\)[:;]?"
                    + "|stream exited with code=-?\\d+:?"
                    + "|unsupported host mode:"
                    + ")\\s*",
            Pattern.CASE_INSENSITIVE);
    /** The daemon also uses last_error for notes about a working stream. */
    private static final String[] NOTE_PREFIXES = {
            "adaptive ", "decode starvation", "no-present recovery"
    };
    private static final String[] MESSAGE_KEYS = {"message", "error", "reason", "detail"};

    private HostError() {
    }

    /**
     * @return null when the text does not describe an error, an empty string for an
     *         error without a usable explanation, otherwise one sentence without JSON
     */
    public static String readable(String raw) {
        String text = raw == null ? "" : ANSI_COLOR.matcher(raw).replaceAll("");
        text = text.replaceAll("\\s+", " ").trim();
        if (text.isEmpty() || isNote(text)) {
            return null;
        }
        text = stripPrefixes(text);
        int json = text.indexOf("{\"");
        if (json >= 0) {
            JSONObject payload = parse(text.substring(json));
            if (json == 0 && payload != null
                    && "client_disconnected".equals(payload.optString("event"))) {
                return null;
            }
            text = join(text.substring(0, json), stripPrefixes(messageOf(payload)));
        }
        return sentence(plain(text));
    }

    private static boolean isNote(String text) {
        String lower = text.toLowerCase(Locale.US);
        for (String prefix : NOTE_PREFIXES) {
            if (lower.startsWith(prefix)) {
                return true;
            }
        }
        return false;
    }

    private static String stripPrefixes(String text) {
        String rest = text;
        while (true) {
            String before = rest;
            rest = withoutMatch(LOG_PREFIX, rest);
            rest = withoutMatch(DAEMON_PREFIX, rest);
            if (rest.equals(before)) {
                return rest;
            }
        }
    }

    private static String withoutMatch(Pattern prefix, String text) {
        Matcher matcher = prefix.matcher(text);
        return matcher.find() ? text.substring(matcher.end()) : text;
    }

    private static JSONObject parse(String text) {
        try {
            return new JSONObject(text);
        } catch (JSONException cutOff) {
            return null;
        }
    }

    private static String messageOf(JSONObject payload) {
        if (payload != null) {
            for (String key : MESSAGE_KEYS) {
                Object value = payload.opt(key);
                if (value instanceof String && !((String) value).trim().isEmpty()) {
                    return ((String) value).replaceAll("\\s+", " ").trim();
                }
            }
        }
        return "";
    }

    private static String join(String context, String message) {
        String head = context.trim();
        while (head.endsWith(":") || head.endsWith(";")) {
            head = head.substring(0, head.length() - 1).trim();
        }
        if (head.isEmpty() || message.isEmpty()) {
            return head + message;
        }
        return head + ": " + message;
    }

    /** Replaces the daemon's internal phrases, which mean nothing to its user. */
    private static String plain(String text) {
        String lower = text.toLowerCase(Locale.US);
        if (lower.startsWith("waiting for explicit") || lower.contains("panicked at")) {
            return "";
        }
        if (lower.startsWith("start timeout waiting for streaming")) {
            return NO_PICTURE_IN_TIME;
        }
        return text;
    }

    private static String sentence(String text) {
        String out = text.trim();
        if (out.isEmpty()) {
            return "";
        }
        if (out.length() > MAX_LENGTH) {
            int cut = out.lastIndexOf(' ', MAX_LENGTH);
            out = out.substring(0, cut > 0 ? cut : MAX_LENGTH) + "\u2026";
        }
        out = out.substring(0, 1).toUpperCase(Locale.US) + out.substring(1);
        char last = out.charAt(out.length() - 1);
        return last == '.' || last == '!' || last == '?' || last == '\u2026' ? out : out + ".";
    }
}
