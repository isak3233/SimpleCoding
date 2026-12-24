package io.github.isak3233.simplecoding;

import android.app.Activity;
import android.app.Application;
import android.app.NativeActivity;
import android.os.Bundle;

/** Körs före aktiviteten och före FCM-tjänsten, även när appen var stängd. */
public final class App extends Application {
    private static volatile int visible;

    static boolean inForeground() {
        return visible > 0;
    }

    @Override
    public void onCreate() {
        super.onCreate();
        registerActivityLifecycleCallbacks(new ActivityLifecycleCallbacks() {
            // Bara huvudaktiviteten räknas, inte OpenActivity.
            @Override
            public void onActivityStarted(Activity activity) {
                if (activity instanceof NativeActivity) {
                    visible++;
                }
            }

            @Override
            public void onActivityStopped(Activity activity) {
                if (activity instanceof NativeActivity && visible > 0) {
                    visible--;
                }
            }

            @Override
            public void onActivityCreated(Activity activity, Bundle state) {}

            @Override
            public void onActivityResumed(Activity activity) {}

            @Override
            public void onActivityPaused(Activity activity) {}

            @Override
            public void onActivitySaveInstanceState(Activity activity, Bundle state) {}

            @Override
            public void onActivityDestroyed(Activity activity) {}
        });
        Push.start(this);
    }
}
