# Push notifications to the phone

The phone gets a notification when a chat on the VM or on a connected computer asks for permission,
has a plan ready or a turn finishes or fails, even when the app is not running. The notifications go
through Firebase Cloud Messaging in your own Firebase project.

For chats on a computer, the desktop app notifies the daemon on the VM (with the chat's title and id),
and the daemon sends the notification through the same Firebase setup. This requires the computer to be on, connected
to the VM and to have the computer relay enabled. The same 5-minute rule applies, answered questions and
cancelled/restarted turns are not notified, and tapping the notification opens the computer's chat in
the mobile app.

## When you are at the computer

While you are using the keyboard or mouse on a computer where the desktop app is connected to the VM,
the phone's notifications wait. After five minutes of inactivity, what happened in the meantime is sent, at most one
notification per chat, and after that everything is sent immediately. A finished or failed turn is dropped if you were
active after it ended; an unanswered question stays until it is answered. The test notification
is always sent immediately. The app only tells your own VM how many seconds the computer has been untouched;
nothing about that goes to Google. On Linux without X11 (for example Wayland) only input in
the app's window counts.

## Set up

1. Open the [Firebase console](https://console.firebase.google.com/) and create a project.
   Google Analytics is not needed.
2. Add an Android app with the package name `io.github.isak3233.simplecoding`.
3. Download `google-services.json` (offered when the app is added, and available afterwards under
   *Project settings → General*).
4. Under *Project settings → Service accounts*: choose *Generate new private key* and save the file
   as `service-account.json`. It is secret. Never put it in a repo.
5. Create the folder on the VM:

   ```sh
   mkdir -p -m 700 ~/.local/share/simplecoding/daemon/firebase
   ```

6. Copy both files there from your computer (replace `user@vm`):

   ```sh
   scp google-services.json service-account.json user@vm:.local/share/simplecoding/daemon/firebase/
   ```

7. Close the key off from other users, otherwise the daemon refuses to read it:

   ```sh
   chmod 600 ~/.local/share/simplecoding/daemon/firebase/service-account.json
   ```

8. In the app: *Settings → Notifications*, turn on, allow notifications and tap *Send test*.

The files are read when they are needed, so the service does not have to be restarted. If the daemon runs with
`SIMPLECODING_DATA_DIR` or `XDG_DATA_HOME`, the folder is instead `$SIMPLECODING_DATA_DIR/daemon/firebase`
or `$XDG_DATA_HOME/simplecoding/daemon/firebase` respectively.

*Not set up on the VM* means that a file is missing or cannot be used, or that the daemon
is too old. The daemon's log says why.

## What goes through Google

Each notification contains only:

- the kind (`approval`, `plan`, `done` or `failed`),
- the chat's title (at most 100 characters),
- the chat's id.

The title of a chat is the beginning of the chat's first message (both on the VM and on a connected
computer), so those words go through Google. Otherwise prompts, replies, code and commands are never sent.
The key in `service-account.json` leaves the VM only as a signature, to `oauth2.googleapis.com`.
