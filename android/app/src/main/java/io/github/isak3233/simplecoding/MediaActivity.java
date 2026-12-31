package io.github.isak3233.simplecoding;

import android.Manifest;
import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.OpenableColumns;
import android.speech.RecognitionListener;
import android.speech.RecognizerIntent;
import android.speech.SpeechRecognizer;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.util.ArrayList;

/**
 * Helper activity and static JNI bridge for Android live speech recognition,
 * image picking, clipboard copy, and external URL opening.
 */
public final class MediaActivity extends Activity {
    private static final String EXTRA_ACTION = "sc_media_action";
    private static final String ACTION_AUDIO_PERM = "audio_perm";
    private static final String ACTION_IMAGE = "image";
    private static final int REQ_AUDIO_PERM = 1001;
    private static final int REQ_IMAGE = 1002;
    private static final int MAX_IMAGE_BYTES = 8 * 1024 * 1024;

    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static SpeechRecognizer recognizer;
    private static Context appContext;
    private static boolean voiceActive = false;
    private static volatile boolean userStopped = false;
    // Set when a dictation starts and kept for its restarts. Empty means automatic.
    private static volatile String voiceLanguage = "";
    private static String pendingVoicePartial = "";
    private static String pendingVoiceCommitted = "";
    private static String pendingVoiceFinal = "";
    private static String pendingImage = "";
    private static String pendingError = "";
    private static final Runnable STOP_CLEANUP = () -> {
        synchronized (MediaActivity.class) {
            if (pendingVoicePartial != null && !pendingVoicePartial.isEmpty()) {
                appendCommitted(pendingVoicePartial);
                pendingVoicePartial = "";
            }
        }
        destroyRecognizer();
    };

    private static synchronized void appendCommitted(String text) {
        if (text == null || text.trim().isEmpty()) {
            return;
        }
        String t = text.trim();
        if (pendingVoiceCommitted == null || pendingVoiceCommitted.isEmpty()) {
            pendingVoiceCommitted = t;
        } else {
            pendingVoiceCommitted = pendingVoiceCommitted + " " + t;
        }
    }

    public static void startVoice(Context context, String language) {
        final Context ctx = context.getApplicationContext();
        appContext = ctx;
        userStopped = false;
        voiceLanguage = language == null ? "" : language;
        synchronized (MediaActivity.class) {
            pendingVoicePartial = "";
            pendingVoiceCommitted = "";
            pendingVoiceFinal = "";
        }
        MAIN.removeCallbacks(STOP_CLEANUP);
        if (ctx.checkSelfPermission(Manifest.permission.RECORD_AUDIO)
                != PackageManager.PERMISSION_GRANTED) {
            Intent intent = new Intent(context, MediaActivity.class);
            intent.putExtra(EXTRA_ACTION, ACTION_AUDIO_PERM);
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            context.startActivity(intent);
            return;
        }
        startRecognizerOnMain(ctx);
    }

    public static void stopVoice() {
        userStopped = true;
        MAIN.post(() -> {
            if (recognizer != null) {
                try {
                    recognizer.stopListening();
                } catch (Exception ignored) {}
                MAIN.removeCallbacks(STOP_CLEANUP);
                MAIN.postDelayed(STOP_CLEANUP, 450);
            } else {
                STOP_CLEANUP.run();
            }
        });
    }

    public static synchronized boolean isVoiceActive() {
        return voiceActive;
    }

    private static synchronized void setVoiceActive(boolean active) {
        voiceActive = active;
    }

    private static void destroyRecognizer() {
        if (recognizer != null) {
            try {
                recognizer.destroy();
            } catch (Exception ignored) {}
            recognizer = null;
        }
        setVoiceActive(false);
    }

    private static void scheduleRestart(Context ctx, long delayMs) {
        MAIN.postDelayed(() -> {
            if (!userStopped) {
                startListeningInternal(ctx);
            }
        }, delayMs);
    }

    private static void startRecognizerOnMain(Context ctx) {
        MAIN.post(() -> {
            if (userStopped) {
                return;
            }
            try {
                destroyRecognizer();
                if (!SpeechRecognizer.isRecognitionAvailable(ctx)) {
                    setError("Speech recognition is not available on this device.");
                    return;
                }
                recognizer = SpeechRecognizer.createSpeechRecognizer(ctx);
                recognizer.setRecognitionListener(new RecognitionListener() {
                    @Override public void onReadyForSpeech(Bundle params) { setVoiceActive(true); }
                    @Override public void onBeginningOfSpeech() { setVoiceActive(true); }
                    @Override public void onRmsChanged(float rmsdB) {}
                    @Override public void onBufferReceived(byte[] buffer) {}
                    @Override public void onEndOfSpeech() {}
                    @Override public void onEvent(int eventType, Bundle params) {}

                    @Override
                    public void onError(int error) {
                        if (!userStopped && (error == SpeechRecognizer.ERROR_NO_MATCH
                                || error == SpeechRecognizer.ERROR_SPEECH_TIMEOUT
                                || error == SpeechRecognizer.ERROR_RECOGNIZER_BUSY)) {
                            // Keep listening seamlessly across short pauses until user stops.
                            setVoiceActive(true);
                            scheduleRestart(ctx, 200);
                            return;
                        }
                        if (error == SpeechRecognizer.ERROR_NO_MATCH
                                || error == SpeechRecognizer.ERROR_SPEECH_TIMEOUT) {
                            // User stopped during silence.
                        } else if (error == SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS) {
                            setError("Microphone permission denied.");
                        } else if (error == SpeechRecognizer.ERROR_NETWORK
                                || error == SpeechRecognizer.ERROR_NETWORK_TIMEOUT) {
                            setError("Network error during speech recognition.");
                        } else if (error != SpeechRecognizer.ERROR_CLIENT) {
                            setError("Speech recognition error (" + error + ").");
                        }
                        MAIN.removeCallbacks(STOP_CLEANUP);
                        destroyRecognizer();
                    }

                    @Override
                    public void onResults(Bundle results) {
                        ArrayList<String> list =
                                results.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
                        String text = (list != null && !list.isEmpty() && list.get(0) != null)
                                ? list.get(0).trim()
                                : "";
                        synchronized (MediaActivity.class) {
                            pendingVoicePartial = "";
                            if (!text.isEmpty()) {
                                if (userStopped) {
                                    appendCommitted(text);
                                    pendingVoiceFinal = pendingVoiceCommitted;
                                    pendingVoiceCommitted = "";
                                } else {
                                    appendCommitted(text);
                                }
                            } else if (userStopped && !pendingVoiceCommitted.isEmpty()) {
                                pendingVoiceFinal = pendingVoiceCommitted;
                                pendingVoiceCommitted = "";
                            }
                        }
                        if (userStopped) {
                            MAIN.removeCallbacks(STOP_CLEANUP);
                            destroyRecognizer();
                        } else {
                            setVoiceActive(true);
                            scheduleRestart(ctx, 100);
                        }
                    }

                    @Override
                    public void onPartialResults(Bundle partialResults) {
                        ArrayList<String> list =
                                partialResults.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION);
                        if (list != null && !list.isEmpty()) {
                            String text = list.get(0);
                            if (text != null && !text.trim().isEmpty()) {
                                setVoicePartial(text.trim());
                            }
                        }
                    }
                });
                startListeningInternal(ctx);
            } catch (Exception e) {
                setError(e.getMessage() != null ? e.getMessage() : "Could not start speech recognition");
                destroyRecognizer();
            }
        });
    }

    private static void startListeningInternal(Context ctx) {
        if (recognizer == null || userStopped) {
            return;
        }
        try {
            Intent intent = new Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH);
            intent.putExtra(
                    RecognizerIntent.EXTRA_LANGUAGE_MODEL,
                    RecognizerIntent.LANGUAGE_MODEL_FREE_FORM);
            String language = voiceLanguage;
            if (!language.isEmpty()) {
                intent.putExtra(RecognizerIntent.EXTRA_LANGUAGE, language);
                intent.putExtra(RecognizerIntent.EXTRA_LANGUAGE_PREFERENCE, language);
            }
            intent.putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true);
            intent.putExtra(RecognizerIntent.EXTRA_CALLING_PACKAGE, ctx.getPackageName());
            intent.putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS, 2000L);
            intent.putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_POSSIBLY_COMPLETE_SILENCE_LENGTH_MILLIS, 1500L);
            setVoiceActive(true);
            recognizer.startListening(intent);
        } catch (Exception e) {
            setError(e.getMessage() != null ? e.getMessage() : "Could not restart speech recognition");
            destroyRecognizer();
        }
    }

    public static void startImagePick(Context context) {
        Intent intent = new Intent(context, MediaActivity.class);
        intent.putExtra(EXTRA_ACTION, ACTION_IMAGE);
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        context.startActivity(intent);
    }

    public static boolean copyText(Context context, String text) {
        try {
            ClipboardManager cm =
                    (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm == null) {
                return false;
            }
            cm.setPrimaryClip(ClipData.newPlainText("SimpleCoding", text == null ? "" : text));
            return true;
        } catch (Exception e) {
            return false;
        }
    }

    public static boolean openUrl(Context context, String url) {
        if (url == null) {
            return false;
        }
        String lower = url.toLowerCase();
        if (!lower.startsWith("http://")
                && !lower.startsWith("https://")
                && !lower.startsWith("mailto:")) {
            return false;
        }
        try {
            Intent intent = new Intent(Intent.ACTION_VIEW, Uri.parse(url));
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            context.startActivity(intent);
            return true;
        } catch (Exception e) {
            return false;
        }
    }

    public static synchronized String takeVoicePartial() {
        String v = pendingVoicePartial;
        pendingVoicePartial = "";
        return v == null ? "" : v;
    }

    public static synchronized String takeVoiceCommitted() {
        String v = pendingVoiceCommitted;
        pendingVoiceCommitted = "";
        return v == null ? "" : v;
    }

    public static synchronized String takeVoice() {
        String v = pendingVoiceFinal;
        pendingVoiceFinal = "";
        return v == null ? "" : v;
    }

    public static synchronized String takeImage() {
        String v = pendingImage;
        pendingImage = "";
        return v == null ? "" : v;
    }

    public static synchronized String takeError() {
        String v = pendingError;
        pendingError = "";
        return v == null ? "" : v;
    }

    private static synchronized void setVoicePartial(String text) {
        pendingVoicePartial = text == null ? "" : text;
    }

    private static synchronized void setVoiceFinal(String text) {
        pendingVoiceFinal = text == null ? "" : text;
    }

    private static synchronized void setImage(String value) {
        pendingImage = value == null ? "" : value;
    }

    private static synchronized void setError(String msg) {
        pendingError = msg == null ? "" : msg;
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (savedInstanceState != null) {
            return;
        }
        String action = getIntent().getStringExtra(EXTRA_ACTION);
        try {
            if (ACTION_AUDIO_PERM.equals(action)) {
                requestPermissions(new String[]{Manifest.permission.RECORD_AUDIO}, REQ_AUDIO_PERM);
            } else if (ACTION_IMAGE.equals(action)) {
                Intent pick = new Intent(Intent.ACTION_GET_CONTENT);
                pick.setType("image/*");
                pick.addCategory(Intent.CATEGORY_OPENABLE);
                startActivityForResult(Intent.createChooser(pick, "Select image"), REQ_IMAGE);
            } else {
                finish();
            }
        } catch (Exception e) {
            setError(e.getMessage() != null ? e.getMessage() : "Could not open picker");
            finish();
        }
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == REQ_AUDIO_PERM) {
            if (grantResults.length > 0 && grantResults[0] == PackageManager.PERMISSION_GRANTED) {
                Context ctx = appContext != null ? appContext : getApplicationContext();
                startRecognizerOnMain(ctx);
            } else {
                setError("Microphone permission is required for voice dictation.");
            }
        }
        returnToMain();
        finish();
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        try {
            if (resultCode == RESULT_OK && data != null) {
                if (requestCode == REQ_IMAGE && data.getData() != null) {
                    handleImage(data.getData());
                }
            }
        } catch (Exception e) {
            setError(e.getMessage() != null ? e.getMessage() : "Failed to read selection");
        } finally {
            returnToMain();
            finish();
        }
    }

    private void handleImage(Uri uri) throws Exception {
        String mime = getContentResolver().getType(uri);
        if (mime == null || mime.isEmpty()) {
            mime = "image/png";
        }
        String ext = extForMime(mime);
        if (ext == null) {
            setError("Unsupported image format: " + mime);
            return;
        }
        String name = queryDisplayName(uri);
        if (name == null || name.isEmpty()) {
            name = "image." + ext;
        }
        name = name.replace('\t', ' ').replace('\n', ' ').replace('\r', ' ');

        File outFile = new File(getCacheDir(), "picked_" + System.currentTimeMillis() + "." + ext);
        int total = 0;
        byte[] buf = new byte[16384];
        try (InputStream in = getContentResolver().openInputStream(uri);
             FileOutputStream out = new FileOutputStream(outFile)) {
            if (in == null) {
                setError("Could not open selected image");
                return;
            }
            int n;
            while ((n = in.read(buf)) != -1) {
                total += n;
                if (total > MAX_IMAGE_BYTES) {
                    outFile.delete();
                    setError("Image is too large (max 8 MB)");
                    return;
                }
                out.write(buf, 0, n);
            }
        }
        if (total == 0) {
            outFile.delete();
            setError("Selected image is empty");
            return;
        }
        setImage(outFile.getAbsolutePath() + "\t" + name + "\t" + mime);
    }

    private String queryDisplayName(Uri uri) {
        try (Cursor c = getContentResolver().query(uri, null, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                int idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (idx >= 0) {
                    return c.getString(idx);
                }
            }
        } catch (Exception ignored) {}
        return null;
    }

    private static String extForMime(String mime) {
        String lower = mime.toLowerCase();
        if (lower.contains("png")) return "png";
        if (lower.contains("jpeg") || lower.contains("jpg")) return "jpg";
        if (lower.contains("webp")) return "webp";
        if (lower.contains("gif")) return "gif";
        return null;
    }

    private void returnToMain() {
        Intent back = new Intent(Intent.ACTION_MAIN)
                .addCategory(Intent.CATEGORY_LAUNCHER)
                .setClassName(this, "android.app.NativeActivity")
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK
                        | Intent.FLAG_ACTIVITY_CLEAR_TOP
                        | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        startActivity(back);
    }
}
