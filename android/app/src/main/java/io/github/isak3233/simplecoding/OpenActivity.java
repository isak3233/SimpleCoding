package io.github.isak3233.simplecoding;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;

/**
 * Mål för notisernas PendingIntent (inte exporterad). NativeActivity byter inte getIntent()
 * när den redan finns, så chattens id lämnas här och hämtas med {@link Push#takeOpened}.
 */
public final class OpenActivity extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        try {
            // Vid återskapande är notisen redan hanterad.
            if (state == null) {
                Push.opened(getIntent().getStringExtra(Push.EXTRA_SESSION));
            }
            startActivity(new Intent(Intent.ACTION_MAIN)
                    .addCategory(Intent.CATEGORY_LAUNCHER)
                    .setClassName(this, "android.app.NativeActivity")
                    // Aldrig en andra NativeActivity: android_main får bara köra en gång.
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK
                            | Intent.FLAG_ACTIVITY_CLEAR_TOP
                            | Intent.FLAG_ACTIVITY_SINGLE_TOP));
        } finally {
            finish();
        }
    }
}
