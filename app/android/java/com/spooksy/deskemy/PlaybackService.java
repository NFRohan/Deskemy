package com.spooksy.deskemy;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.graphics.drawable.Icon;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.IBinder;
import android.os.PowerManager;
import android.util.Log;

/**
 * The lecture playing, as Android sees it: the media session (lock screen,
 * headset buttons, the shade's controls) and the notification that lets it
 * go on with the app out of sight. mpv does the playing, in the activity's
 * process; this only says so. Everything here runs on the UI thread.
 */
public final class PlaybackService extends Service {
    private static final String TAG = "Deskemy";
    private static final String CHANNEL = "playback";
    private static final int ID = 1;
    private static final String ACTION = "action";

    /** What's playing; null once nothing is loaded. */
    static final class Now {
        String title = "";
        String course = "";
        boolean playing;
        boolean next;
        boolean previous;
        long position;
        long duration;
        float speed = 1f;
    }

    private static Now now;
    private static PlaybackService running;

    private MediaSession session;
    private PowerManager.WakeLock wake;
    private boolean foreground;

    /** Follow the player: starts the service with a lecture, ends it after. */
    static void update(Context context, Now state) {
        now = state;
        if (running != null) {
            running.show();
        } else if (state != null && state.playing) {
            try {
                context.startForegroundService(new Intent(context, PlaybackService.class));
            } catch (RuntimeException e) {
                // Not allowed from the background; the next play in sight does it.
                Log.w(TAG, "playback service", e);
            }
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        running = this;
        getSystemService(NotificationManager.class).createNotificationChannel(
                new NotificationChannel(CHANNEL, "Playback", NotificationManager.IMPORTANCE_LOW));
        wake = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "deskemy:playback");
        wake.setReferenceCounted(false);
        session = new MediaSession(this, "Deskemy");
        session.setCallback(new MediaSession.Callback() {
            @Override
            public void onPlay() {
                DeskemyActivity.event("media", "play");
            }

            @Override
            public void onPause() {
                DeskemyActivity.event("media", "pause");
            }

            @Override
            public void onSkipToNext() {
                DeskemyActivity.event("media", "next");
            }

            @Override
            public void onSkipToPrevious() {
                DeskemyActivity.event("media", "previous");
            }

            @Override
            public void onFastForward() {
                DeskemyActivity.event("media", "forward");
            }

            @Override
            public void onRewind() {
                DeskemyActivity.event("media", "rewind");
            }

            @Override
            public void onSeekTo(long position) {
                DeskemyActivity.event("media", "seek " + position);
            }

            @Override
            public void onStop() {
                DeskemyActivity.event("media", "pause");
            }
        });
        session.setActive(true);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent == null ? null : intent.getStringExtra(ACTION);
        if (action != null) {
            DeskemyActivity.event("media", action);
        }
        // Started for the foreground, it has to go there, even to stop again.
        goForeground();
        show();
        return START_NOT_STICKY;
    }

    private void goForeground() {
        if (foreground) {
            return;
        }
        try {
            startForeground(ID, notification(), ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
            foreground = true;
        } catch (RuntimeException e) {
            Log.w(TAG, "playback in the foreground", e);
        }
    }

    private void show() {
        Now state = now;
        if (state == null) {
            stopForeground(STOP_FOREGROUND_REMOVE);
            stopSelf();
            return;
        }
        long actions = PlaybackState.ACTION_PLAY | PlaybackState.ACTION_PAUSE | PlaybackState.ACTION_PLAY_PAUSE
                | PlaybackState.ACTION_SEEK_TO | PlaybackState.ACTION_FAST_FORWARD | PlaybackState.ACTION_REWIND;
        if (state.next) {
            actions |= PlaybackState.ACTION_SKIP_TO_NEXT;
        }
        if (state.previous) {
            actions |= PlaybackState.ACTION_SKIP_TO_PREVIOUS;
        }
        session.setPlaybackState(new PlaybackState.Builder()
                .setActions(actions)
                .setState(state.playing ? PlaybackState.STATE_PLAYING : PlaybackState.STATE_PAUSED,
                        state.position, state.playing ? state.speed : 0f)
                .build());
        session.setMetadata(new MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, state.title)
                .putString(MediaMetadata.METADATA_KEY_ARTIST, state.course)
                .putLong(MediaMetadata.METADATA_KEY_DURATION, state.duration)
                .build());
        if (state.playing) {
            wake.acquire(6 * 60 * 60 * 1000L);
            goForeground();
        } else {
            wake.release();
            // Paused: the notification stays, but can be swiped away.
            stopForeground(STOP_FOREGROUND_DETACH);
            foreground = false;
        }
        getSystemService(NotificationManager.class).notify(ID, notification());
    }

    private Notification notification() {
        Now state = now == null ? new Now() : now;
        Intent open = new Intent(this, DeskemyActivity.class)
                .setAction(Intent.ACTION_MAIN)
                .addCategory(Intent.CATEGORY_LAUNCHER)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        return new Notification.Builder(this, CHANNEL)
                .setSmallIcon(R.drawable.ic_notification)
                .setContentTitle(state.title)
                .setContentText(state.course)
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .setOngoing(state.playing)
                .setShowWhen(false)
                .setContentIntent(PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE))
                .addAction(action(android.R.drawable.ic_media_rew, "Back 10 seconds", "rewind", 1))
                .addAction(state.playing
                        ? action(android.R.drawable.ic_media_pause, "Pause", "pause", 2)
                        : action(android.R.drawable.ic_media_play, "Play", "play", 3))
                .addAction(action(android.R.drawable.ic_media_ff, "Forward 10 seconds", "forward", 4))
                .setStyle(new Notification.MediaStyle()
                        .setMediaSession(session.getSessionToken())
                        .setShowActionsInCompactView(0, 1, 2))
                .build();
    }

    private Notification.Action action(int icon, String title, String what, int code) {
        Intent intent = new Intent(this, PlaybackService.class).putExtra(ACTION, what);
        PendingIntent pending = PendingIntent.getForegroundService(this, code, intent,
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        return new Notification.Action.Builder(Icon.createWithResource(this, icon), title, pending).build();
    }

    @Override
    public void onTaskRemoved(Intent rootIntent) {
        // Swiped away in Recents: the app is closing.
        DeskemyActivity.event("media", "pause");
        stopForeground(STOP_FOREGROUND_REMOVE);
        stopSelf();
    }

    @Override
    public void onDestroy() {
        running = null;
        wake.release();
        session.release();
        getSystemService(NotificationManager.class).cancel(ID);
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
