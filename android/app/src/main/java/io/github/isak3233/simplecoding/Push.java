package io.github.isak3233.simplecoding;

import android.Manifest;
import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Build;
import android.util.Log;
import com.google.android.gms.tasks.Task;
import com.google.android.gms.tasks.Tasks;
import com.google.firebase.FirebaseApp;
import com.google.firebase.FirebaseOptions;
import com.google.firebase.installations.FirebaseInstallations;
import com.google.firebase.messaging.FirebaseMessaging;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import java.util.regex.Pattern;

/**
 * Pushnotiser, anropas från Rust via JNI. De publika metoderna får anropas från vilken tråd
 * som helst och kastar aldrig.
 *
 * <p>Rust: NativeActivitys egna trådar använder systemets klassladdare, så
 * {@code FindClass("io/github/isak3233/simplecoding/Push")} hittar inte klassen. Ladda den
 * med {@code activity.getClassLoader().loadClass("io.github.isak3233.simplecoding.Push")}.
 */
public final class Push {
    static final String EXTRA_SESSION = "session_id";

    private static final String TAG = "SimpleCodingPush";
    private static final String PREFS = "push";
    private static final String[] CONFIG = {"projectId", "appId", "apiKey", "senderId"};
    /** Daemonens testnotis hör inte till någon chat. */
    private static final String TEST_SESSION = "00000000-0000-0000-0000-000000000000";
    private static final int NOTIFICATION_ID = 1;
    private static final int PERMISSION_REQUEST = 43;
    private static final Pattern UUID = Pattern.compile(
            "[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}");

    /** Skyddar inställningarna. Hålls aldrig under nätverksanrop. */
    private static final Object LOCK = new Object();
    /** En tråd: Firebase startas, byts och stängs i anropsordning. */
    private static final ExecutorService WORKER = Executors.newSingleThreadExecutor();
    private static final AtomicReference<String> OPENED = new AtomicReference<>();

    private Push() {}

    public static void configure(
            Context c, String projectId, String appId, String apiKey, String senderId) {
        try {
            Context app = c.getApplicationContext();
            String[] values = {projectId, appId, apiKey, senderId};
            for (String value : values) {
                if (value == null || value.isEmpty()) {
                    fail(app, "Incomplete push configuration");
                    return;
                }
            }
            synchronized (LOCK) {
                SharedPreferences.Editor edit = prefs(app).edit();
                String[] old = config(app);
                for (int i = 0; i < CONFIG.length; i++) {
                    if (old == null || !old[i].equals(values[i])) {
                        edit.remove("token");
                    }
                    edit.putString(CONFIG[i], values[i]);
                }
                edit.remove("error").apply();
            }
            WORKER.execute(() -> refresh(app, values));
        } catch (Throwable e) {
            Log.w(TAG, "configure", e);
        }
    }

    public static String token(Context c) {
        try {
            return prefs(c).getString("token", "");
        } catch (Throwable e) {
            return "";
        }
    }

    public static String error(Context c) {
        try {
            return prefs(c).getString("error", "");
        } catch (Throwable e) {
            return "";
        }
    }

    public static void disable(Context c) {
        try {
            Context app = c.getApplicationContext();
            synchronized (LOCK) {
                prefs(app).edit().clear().apply();
            }
            WORKER.execute(() -> {
                try {
                    remove(app);
                } catch (Throwable e) {
                    Log.w(TAG, "disable", e);
                }
            });
        } catch (Throwable e) {
            Log.w(TAG, "disable", e);
        }
    }

    public static boolean allowed(Context c) {
        try {
            return c.getSystemService(NotificationManager.class).areNotificationsEnabled();
        } catch (Throwable e) {
            return false;
        }
    }

    public static void askPermission(Activity a) {
        try {
            if (Build.VERSION.SDK_INT < 33) {
                return;
            }
            a.runOnUiThread(() -> {
                try {
                    if (a.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                            != PackageManager.PERMISSION_GRANTED) {
                        a.requestPermissions(
                                new String[] {Manifest.permission.POST_NOTIFICATIONS},
                                PERMISSION_REQUEST);
                    }
                } catch (Throwable e) {
                    Log.w(TAG, "askPermission", e);
                }
            });
        } catch (Throwable e) {
            Log.w(TAG, "askPermission", e);
        }
    }

    /**
     * Chatten vars notis användaren tryckte på, en gång, annars "". Fungerar både vid kallstart
     * och när appen redan är öppen; fråga vid start och vid varje Resume.
     */
    public static String takeOpened(Activity a) {
        String id = OPENED.getAndSet(null);
        return id == null ? "" : id;
    }

    public static void clear(Context c, String sessionId) {
        try {
            if (sessionId != null) {
                c.getSystemService(NotificationManager.class).cancel(sessionId, NOTIFICATION_ID);
            }
        } catch (Throwable e) {
            Log.w(TAG, "clear", e);
        }
    }

    /** Från App.onCreate: kanaler och Firebase från sparad konfiguration. */
    static void start(Context app) {
        try {
            channels(app);
            String[] values = config(app);
            if (values != null) {
                // Synkront: FCM-tjänsten kan köras direkt efter onCreate.
                initialise(app, values);
            }
        } catch (Throwable e) {
            fail(app, describe(e));
        }
    }

    static void opened(String sessionId) {
        if (sessionId != null && UUID.matcher(sessionId).matches()) {
            OPENED.set(sessionId);
        }
    }

    static void newToken(Context c, String token) {
        try {
            synchronized (LOCK) {
                if (token != null && config(c) != null) {
                    prefs(c).edit().putString("token", token).remove("error").apply();
                }
            }
        } catch (Throwable e) {
            Log.w(TAG, "newToken", e);
        }
    }

    static void show(Context c, String kind, String sessionId, String title) {
        try {
            // Efter disable() kan meddelanden fortfarande komma; visa dem inte.
            if (kind == null
                    || sessionId == null
                    || !UUID.matcher(sessionId).matches()
                    || config(c) == null
                    // Testnotisen skickas från appen och ska synas även där.
                    || (App.inForeground() && !TEST_SESSION.equals(sessionId))) {
                return;
            }
            String channel;
            String text;
            switch (kind) {
                case "approval":
                    channel = "approvals";
                    text = "Needs your approval";
                    break;
                case "plan":
                    channel = "plans";
                    text = "Plan ready";
                    break;
                case "done":
                    channel = "runs";
                    text = "Run finished";
                    break;
                case "failed":
                    channel = "runs";
                    text = "Run failed";
                    break;
                default:
                    return;
            }
            channels(c);
            // data gör varje chatts PendingIntent unik.
            Intent open = new Intent(c, OpenActivity.class)
                    .setData(Uri.parse("simplecoding://session/" + sessionId))
                    .putExtra(EXTRA_SESSION, sessionId)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            PendingIntent tap = PendingIntent.getActivity(
                    c, 0, open,
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
            Notification notification = new Notification.Builder(c, channel)
                    .setSmallIcon(R.drawable.ic_notification)
                    .setContentTitle(shorten(title))
                    .setContentText(text)
                    .setContentIntent(tap)
                    .setAutoCancel(true)
                    .build();
            c.getSystemService(NotificationManager.class)
                    .notify(sessionId, NOTIFICATION_ID, notification);
        } catch (Throwable e) {
            Log.w(TAG, "show", e);
        }
    }

    private static String shorten(String title) {
        String clean = title == null ? "" : title.replaceAll("[\\p{Cc}\\p{Cf}]+", " ").trim();
        if (clean.isEmpty()) {
            return "SimpleCoding";
        }
        return clean.codePointCount(0, clean.length()) <= 100
                ? clean
                : clean.substring(0, clean.offsetByCodePoints(0, 100)) + "…";
    }

    private static void channels(Context c) {
        NotificationManager manager = c.getSystemService(NotificationManager.class);
        manager.createNotificationChannel(new NotificationChannel(
                "approvals", "Approvals", NotificationManager.IMPORTANCE_HIGH));
        manager.createNotificationChannel(new NotificationChannel(
                "plans", "Plans", NotificationManager.IMPORTANCE_DEFAULT));
        manager.createNotificationChannel(new NotificationChannel(
                "runs", "Runs", NotificationManager.IMPORTANCE_DEFAULT));
    }

    /** På arbetstråden: rätt FirebaseApp för värdena, sedan en färsk token. */
    private static void refresh(Context app, String[] values) {
        try {
            if (!current(app, values)) {
                return;
            }
            if (!FirebaseApp.getApps(app).isEmpty() && !matches(FirebaseApp.getInstance(), values)) {
                remove(app);
            }
            initialise(app, values);
            String token = await(FirebaseMessaging.getInstance().getToken());
            synchronized (LOCK) {
                if (current(app, values)) {
                    prefs(app).edit().putString("token", token).remove("error").apply();
                }
            }
        } catch (Throwable e) {
            Log.w(TAG, "token", e);
            synchronized (LOCK) {
                if (current(app, values)) {
                    fail(app, describe(e));
                }
            }
        }
    }

    private static synchronized void initialise(Context app, String[] values) {
        if (FirebaseApp.getApps(app).isEmpty()) {
            FirebaseApp.initializeApp(app, new FirebaseOptions.Builder()
                    .setProjectId(values[0])
                    .setApplicationId(values[1])
                    .setApiKey(values[2])
                    .setGcmSenderId(values[3])
                    .build());
        }
    }

    /** Tar bort token och installation så långt det går, och sedan FirebaseApp. */
    private static void remove(Context app) {
        if (FirebaseApp.getApps(app).isEmpty()) {
            return;
        }
        FirebaseApp old = FirebaseApp.getInstance();
        try {
            await(FirebaseMessaging.getInstance().deleteToken());
        } catch (Throwable e) {
            Log.w(TAG, "deleteToken", e);
        }
        try {
            await(FirebaseInstallations.getInstance(old).delete());
        } catch (Throwable e) {
            Log.w(TAG, "delete installation", e);
        }
        old.delete();
    }

    private static boolean matches(FirebaseApp app, String[] values) {
        FirebaseOptions options = app.getOptions();
        return values[0].equals(options.getProjectId())
                && values[1].equals(options.getApplicationId())
                && values[2].equals(options.getApiKey())
                && values[3].equals(options.getGcmSenderId());
    }

    private static <T> T await(Task<T> task) throws Exception {
        return Tasks.await(task, 30, TimeUnit.SECONDS);
    }

    private static SharedPreferences prefs(Context c) {
        return c.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    private static String[] config(Context c) {
        String[] values = new String[CONFIG.length];
        for (int i = 0; i < CONFIG.length; i++) {
            values[i] = prefs(c).getString(CONFIG[i], null);
            if (values[i] == null) {
                return null;
            }
        }
        return values;
    }

    private static boolean current(Context c, String[] values) {
        String[] stored = config(c);
        return stored != null && java.util.Arrays.equals(stored, values);
    }

    private static void fail(Context c, String message) {
        try {
            prefs(c).edit().putString("error", message).apply();
        } catch (Throwable e) {
            Log.w(TAG, message, e);
        }
    }

    private static String describe(Throwable e) {
        // Firebase lindar in felet flera gånger; den innersta orsaken säger något.
        Throwable cause = e;
        while (cause.getCause() != null && cause.getCause() != cause) {
            cause = cause.getCause();
        }
        String message = cause.getMessage();
        return message == null || message.isEmpty() ? cause.getClass().getSimpleName() : message;
    }
}
