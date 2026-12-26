package com.spooksy.deskemy;

import android.app.Activity;
import android.app.NativeActivity;
import android.app.PendingIntent;
import android.app.PictureInPictureParams;
import android.app.RemoteAction;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ActivityInfo;
import android.content.res.Configuration;
import android.graphics.Rect;
import android.graphics.drawable.Icon;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.PowerManager;
import android.os.storage.StorageManager;
import android.os.storage.StorageVolume;
import android.provider.Settings;
import android.util.Log;
import android.util.Rational;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.Toast;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

/**
 * Deskemy's one activity. The app is native (Rust, Slint): this gives it what
 * only Java can reach. Rust calls {@link #call}; what happens on Android's
 * side goes back through {@link #event}.
 *
 * <p>The native code runs on a thread of its own, and Android's lifecycle
 * calls wait for it. So nothing here may make that thread wait for the UI
 * thread: work for it is posted, never awaited.
 */
public final class DeskemyActivity extends NativeActivity {
    private static final String TAG = "Deskemy";
    private static final String PIP_ACTION = "com.spooksy.deskemy.PIP";

    static {
        System.loadLibrary("deskemy_app");
    }

    private static native void onEvent(String name, String value);

    /** Tell the app. Safe at any time: before it's up, there's no one to tell. */
    static void event(String name, String value) {
        try {
            onEvent(name, value);
        } catch (UnsatisfiedLinkError e) {
            Log.w(TAG, "event " + name + ": not loaded");
        }
    }

    // The picture-in-picture window's state, as the player last had it.
    private boolean pipAuto;
    private boolean playing;
    private Rational aspect = new Rational(16, 9);
    private Rect video;
    private boolean fullscreen;
    private AudioFocusRequest focus;
    private boolean pausedForFocus;
    private boolean stopped;

    private final BroadcastReceiver receiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            if (PIP_ACTION.equals(intent.getAction())) {
                event("media", intent.getStringExtra("action"));
            } else if (AudioManager.ACTION_AUDIO_BECOMING_NOISY.equals(intent.getAction())) {
                // Headphones pulled out.
                event("media", "pause");
            }
        }
    };

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().setDecorFitsSystemWindows(false);
        registerReceiver(receiver, new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY));
        IntentFilter pip = new IntentFilter(PIP_ACTION);
        if (Build.VERSION.SDK_INT >= 33) {
            registerReceiver(receiver, pip, Context.RECEIVER_NOT_EXPORTED);
        } else {
            // Before 33 a receiver can't be kept private without a permission;
            // all this one does is play and pause.
            registerReceiver(receiver, pip);
        }
        focus = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(new AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                        .build())
                .setWillPauseWhenDucked(true)
                .setOnAudioFocusChangeListener(this::onFocus)
                .build();
    }

    @Override
    protected void onDestroy() {
        unregisterReceiver(receiver);
        PlaybackService.update(getApplicationContext(), null);
        super.onDestroy();
    }

    /** Another app wants the sound: a call pauses the lecture until it's over. */
    private void onFocus(int change) {
        if (change == AudioManager.AUDIOFOCUS_GAIN) {
            if (pausedForFocus) {
                pausedForFocus = false;
                event("media", "play");
            }
        } else if (playing) {
            pausedForFocus = change != AudioManager.AUDIOFOCUS_LOSS;
            event("media", "pause");
        }
    }

    @Override
    protected void onStart() {
        stopped = false;
        super.onStart();
    }

    @Override
    protected void onStop() {
        stopped = true;
        super.onStop();
    }

    @Override
    protected void onUserLeaveHint() {
        super.onUserLeaveHint();
        // From 31 Android does this itself (setAutoEnterEnabled), more smoothly.
        if (Build.VERSION.SDK_INT < 31 && pipAuto && playing) {
            enterPip();
        }
    }

    @Override
    public void onPictureInPictureModeChanged(boolean in, Configuration config) {
        super.onPictureInPictureModeChanged(in, config);
        event("pip", in ? "1" : "0");
        // Stopped already, with the screen on: closed, not opened up again.
        if (!in && stopped && getSystemService(PowerManager.class).isInteractive()) {
            event("pip-closed", "");
        }
    }

    @Override
    public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (focused) {
            applyBars();
        }
    }

    private void applyBars() {
        WindowInsetsController bars = getWindow().getInsetsController();
        if (bars == null) {
            return;
        }
        if (fullscreen) {
            bars.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            bars.hide(WindowInsets.Type.systemBars());
        } else {
            bars.show(WindowInsets.Type.systemBars());
        }
    }

    private RemoteAction pipAction(int icon, String title, String what, int code) {
        Intent intent = new Intent(PIP_ACTION).setPackage(getPackageName()).putExtra("action", what);
        PendingIntent pending = PendingIntent.getBroadcast(this, code, intent,
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        return new RemoteAction(Icon.createWithResource(this, icon), title, title, pending);
    }

    private PictureInPictureParams pipParams() {
        List<RemoteAction> actions = new ArrayList<>();
        actions.add(pipAction(android.R.drawable.ic_media_rew, "Back 10 seconds", "rewind", 11));
        actions.add(playing
                ? pipAction(android.R.drawable.ic_media_pause, "Pause", "pause", 12)
                : pipAction(android.R.drawable.ic_media_play, "Play", "play", 13));
        actions.add(pipAction(android.R.drawable.ic_media_ff, "Forward 10 seconds", "forward", 14));
        PictureInPictureParams.Builder params =
                new PictureInPictureParams.Builder().setAspectRatio(aspect).setActions(actions);
        if (video != null) {
            params.setSourceRectHint(video);
        }
        if (Build.VERSION.SDK_INT >= 31) {
            params.setAutoEnterEnabled(pipAuto && playing).setSeamlessResizeEnabled(true);
        }
        return params.build();
    }

    private boolean enterPip() {
        try {
            return enterPictureInPictureMode(pipParams());
        } catch (RuntimeException e) {
            Log.w(TAG, "picture-in-picture", e);
            return false;
        }
    }

    private void updatePip() {
        try {
            setPictureInPictureParams(pipParams());
        } catch (RuntimeException e) {
            // Devices without it.
            Log.w(TAG, "picture-in-picture", e);
        }
    }

    /**
     * From Rust, on any of its threads. Failures come back as "error:" and
     * why; nothing to say is "".
     */
    public String call(String op, String arg) {
        try {
            String result = run(op, arg);
            return result == null ? "" : result;
        } catch (Exception e) {
            String why = e.getLocalizedMessage();
            if (e instanceof IOException) {
                // No network, no such release: Rust knows what it means.
                Log.i(TAG, op + ": " + why);
            } else {
                Log.w(TAG, op, e);
            }
            return "error:" + (why == null ? e.getClass().getSimpleName() : why);
        }
    }

    private String run(String op, String arg) throws Exception {
        switch (op) {
            case "storage-granted":
                return Environment.isExternalStorageManager() ? "1" : "";
            case "storage-ask":
                askForStorage();
                return "";
            case "volumes":
                return volumes();
            case "open-file":
                openFile(new File(arg));
                return "";
            case "licenses":
                return licenses().getAbsolutePath();
            case "open-url":
                startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(arg)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
                return "";
            case "install":
                install(new File(arg));
                return "";
            case "fetch": {
                String[] parts = arg.split("\n", -1);
                return fetch(parts[0], parts[1]);
            }
            case "clipboard-image":
                return clipboardImage(new File(arg)) ? "1" : "";
            case "awake":
                runOnUiThread(() -> {
                    if (arg.equals("1")) {
                        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                    } else {
                        getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                    }
                });
                return "";
            case "fullscreen":
                // "1 landscape" and "1 portrait" turn it, however it's held.
                runOnUiThread(() -> {
                    fullscreen = arg.startsWith("1");
                    setRequestedOrientation(arg.endsWith("landscape")
                            ? ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                            : arg.endsWith("portrait") ? ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                            : ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED);
                    applyBars();
                });
                return "";
            case "light-bars":
                runOnUiThread(() -> {
                    WindowInsetsController bars = getWindow().getInsetsController();
                    if (bars != null) {
                        // "10": dark icons at the top, light ones at the bottom.
                        int top = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS;
                        int bottom = WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                        bars.setSystemBarsAppearance(
                                (arg.charAt(0) == '1' ? top : 0) | (arg.charAt(1) == '1' ? bottom : 0), top | bottom);
                    }
                });
                return "";
            case "pip":
                runOnUiThread(() -> {
                    if (!enterPip()) {
                        Toast.makeText(this, "Picture-in-picture isn't available. It may be off for Deskemy in "
                                + "Android's settings.", Toast.LENGTH_LONG).show();
                    }
                });
                return "";
            case "pip-params":
                pipParams(arg.split(" "));
                return "";
            case "playing":
                playing(arg);
                return "";
            case "toast":
                runOnUiThread(() -> Toast.makeText(this, arg, Toast.LENGTH_LONG).show());
                return "";
            case "home":
                runOnUiThread(() -> moveTaskToBack(true));
                return "";
            case "restart":
                startActivity(Intent.makeRestartActivityTask(getComponentName()));
                return "";
            default:
                throw new IllegalArgumentException("no such call: " + op);
        }
    }

    private void askForStorage() {
        Uri app = Uri.fromParts("package", getPackageName(), null);
        try {
            startActivity(new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, app));
        } catch (RuntimeException e) {
            // Some devices only have the list of every app.
            startActivity(new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION));
        }
    }

    /** The device's storage: a line each, its folder, a tab and its name. */
    private String volumes() {
        StringBuilder out = new StringBuilder();
        for (StorageVolume volume : getSystemService(StorageManager.class).getStorageVolumes()) {
            File dir = volume.getDirectory();
            if (dir != null) {
                out.append(dir.getAbsolutePath()).append('\t').append(volume.getDescription(this)).append('\n');
            }
        }
        return out.toString();
    }

    /** The licenses, out of the APK and into files other apps can be lent. */
    private File licenses() throws IOException {
        File dir = new File(getCacheDir(), "Licenses");
        dir.mkdirs();
        for (String name : getAssets().list("licenses")) {
            try (InputStream in = getAssets().open("licenses/" + name);
                    OutputStream out = new FileOutputStream(new File(dir, name))) {
                byte[] buffer = new byte[8192];
                for (int n; (n = in.read(buffer)) > 0; ) {
                    out.write(buffer, 0, n);
                }
            }
        }
        return dir;
    }

    private void openFile(File file) {
        Intent intent = new Intent(Intent.ACTION_VIEW);
        intent.setDataAndType(FileProvider.uri(this, file), FileProvider.mime(file.getName()));
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
        startActivity(intent);
    }

    private void install(File apk) {
        startActivity(new Intent(Intent.ACTION_VIEW)
                .setDataAndType(FileProvider.uri(this, apk), "application/vnd.android.package-archive")
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK));
    }

    /**
     * Get a web address: its text, or with a file to put it in, "" once it's
     * all there ("fetch" events say how far it is). Waits; not for the UI.
     */
    private static String fetch(String address, String dest) throws IOException {
        HttpURLConnection connection = (HttpURLConnection) new URL(address).openConnection();
        connection.setConnectTimeout(15_000);
        connection.setReadTimeout(30_000);
        connection.setRequestProperty("User-Agent", "Deskemy");
        try {
            int status = connection.getResponseCode();
            if (status == 404) {
                throw new IOException("not found (404)");
            }
            if (status != 200) {
                throw new IOException("the server answered " + status);
            }
            long total = connection.getContentLengthLong();
            try (InputStream in = connection.getInputStream();
                    OutputStream out = dest.isEmpty() ? new ByteArrayOutputStream() : new FileOutputStream(dest)) {
                byte[] buffer = new byte[1 << 16];
                long received = 0;
                long told = 0;
                for (int n; (n = in.read(buffer)) > 0; ) {
                    out.write(buffer, 0, n);
                    received += n;
                    if (!dest.isEmpty() && received - told > (1 << 19)) {
                        told = received;
                        event("fetch", received + " " + total);
                    }
                }
                if (total > 0 && received != total) {
                    throw new IOException("the download was cut short");
                }
                return dest.isEmpty()
                        ? new String(((ByteArrayOutputStream) out).toByteArray(), StandardCharsets.UTF_8)
                        : "";
            }
        } finally {
            connection.disconnect();
        }
    }

    /** Copy the clipboard's image, if it has one, into {@code dest}. */
    private boolean clipboardImage(File dest) throws IOException {
        ClipData clip = getSystemService(ClipboardManager.class).getPrimaryClip();
        for (int i = 0; clip != null && i < clip.getItemCount(); i++) {
            Uri uri = clip.getItemAt(i).getUri();
            String type = uri == null ? null : getContentResolver().getType(uri);
            if (type == null || !type.startsWith("image/")) {
                continue;
            }
            try (InputStream in = getContentResolver().openInputStream(uri);
                    OutputStream out = new FileOutputStream(dest)) {
                byte[] buffer = new byte[1 << 16];
                for (int n; (n = in.read(buffer)) > 0; ) {
                    out.write(buffer, 0, n);
                }
            }
            return true;
        }
        return false;
    }

    /** "auto width height left top right bottom" (the video on screen). */
    private void pipParams(String[] p) {
        runOnUiThread(() -> {
            pipAuto = p[0].equals("1");
            // Android takes no shape beyond 2.39:1.
            double shape = Math.max(1 / 2.38, Math.min(2.38, Double.parseDouble(p[1]) / Double.parseDouble(p[2])));
            aspect = new Rational((int) Math.round(shape * 1000), 1000);
            video = new Rect(Integer.parseInt(p[3]), Integer.parseInt(p[4]), Integer.parseInt(p[5]),
                    Integer.parseInt(p[6]));
            updatePip();
        });
    }

    /**
     * What's playing, a line each: playing (1 / 0), position and duration in
     * ms, speed, next (1 / 0), previous (1 / 0), title, course. "" for nothing.
     */
    private void playing(String arg) {
        PlaybackService.Now state = null;
        if (!arg.isEmpty()) {
            String[] p = arg.split("\n", -1);
            state = new PlaybackService.Now();
            state.playing = p[0].equals("1");
            state.position = Long.parseLong(p[1]);
            state.duration = Long.parseLong(p[2]);
            state.speed = Float.parseFloat(p[3]);
            state.next = p[4].equals("1");
            state.previous = p[5].equals("1");
            state.title = p[6];
            state.course = p[7];
        }
        PlaybackService.Now now = state;
        runOnUiThread(() -> {
            boolean was = playing;
            playing = now != null && now.playing;
            if (playing != was) {
                AudioManager audio = getSystemService(AudioManager.class);
                if (playing) {
                    pausedForFocus = false;
                    audio.requestAudioFocus(focus);
                } else if (!pausedForFocus) {
                    audio.abandonAudioFocusRequest(focus);
                }
                updatePip();
            }
            PlaybackService.update(getApplicationContext(), now);
        });
    }
}
