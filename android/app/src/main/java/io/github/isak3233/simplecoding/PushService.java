package io.github.isak3233.simplecoding;

import com.google.firebase.messaging.FirebaseMessagingService;
import com.google.firebase.messaging.RemoteMessage;
import java.util.Map;

/** Tar emot datameddelanden. All data behandlas som opålitlig. */
public final class PushService extends FirebaseMessagingService {
    @Override
    public void onMessageReceived(RemoteMessage message) {
        Map<String, String> data = message.getData();
        Push.show(this, data.get("kind"), data.get("session_id"), data.get("title"));
    }

    @Override
    public void onNewToken(String token) {
        Push.newToken(this, token);
    }
}
