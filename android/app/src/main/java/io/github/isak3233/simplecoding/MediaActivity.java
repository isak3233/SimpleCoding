package io.github.isak3233.simplecoding;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Bundle;
import android.provider.OpenableColumns;
import android.speech.RecognizerIntent;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.util.ArrayList;

/**
 * Transparent helper activity for Android speech recognition and image picking.
 * Results are stored in static slots and polled from Rust over JNI, matching Push.java.
 */
public final class MediaActivity extends Activity {
    private static final String EXTRA_ACTION = "sc_media_action";
    private static final String ACTION_VOICE = "voice";
    private static final String ACTION_IMAGE = "image";
    private static final int REQ_VOICE = 1001;
    private static final int REQ_IMAGE = 1002;
    private static final int MAX_IMAGE_BYTES = 8 * 1024 * 1024;

    private static String pendingVoice = "";
    private static String pendingImage = "";
    private static String pendingError = "";

    public static void startVoice(Context context) {
        Intent intent = new Intent(context, MediaActivity.class);
        intent.putExtra(EXTRA_ACTION, ACTION_VOICE);
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        context.startActivity(intent);
    }

    public static void startImagePick(Context context) {
        Intent intent = new Intent(context, MediaActivity.class);
        intent.putExtra(EXTRA_ACTION, ACTION_IMAGE);
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        context.startActivity(intent);
    }

    public static synchronized String takeVoice() {
        String v = pendingVoice;
        pendingVoice = "";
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

    private static synchronized void setVoice(String text) {
        pendingVoice = text == null ? "" : text;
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
            if (ACTION_VOICE.equals(action)) {
                Intent speech = new Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH);
                speech.putExtra(
                        RecognizerIntent.EXTRA_LANGUAGE_MODEL,
                        RecognizerIntent.LANGUAGE_MODEL_FREE_FORM);
                speech.putExtra(RecognizerIntent.EXTRA_PROMPT, "Speak…");
                startActivityForResult(speech, REQ_VOICE);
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
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        try {
            if (resultCode == RESULT_OK && data != null) {
                if (requestCode == REQ_VOICE) {
                    ArrayList<String> results =
                            data.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS);
                    if (results != null && !results.isEmpty()) {
                        String text = results.get(0);
                        if (text != null && !text.trim().isEmpty()) {
                            setVoice(text.trim());
                        }
                    }
                } else if (requestCode == REQ_IMAGE && data.getData() != null) {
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
