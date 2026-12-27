package com.popcornnative.app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.app.UiModeManager
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.os.Binder
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import androidx.core.app.NotificationCompat

class StreamingService : Service() {
    companion object {
        const val CHANNEL_ID = "popcorn_native_stream"
        const val NOTIF_ID = 1001
        const val ACTION_STOP = "com.popcornnative.app.ACTION_STOP"
    }

    inner class LocalBinder : Binder() {
        fun getService(): StreamingService = this@StreamingService
    }

    private val binder = LocalBinder()
    private lateinit var prefs: AppPrefs
    private lateinit var engine: TorrentEngine
    private lateinit var server: LocalHttpServer
    private var wakeLock: PowerManager.WakeLock? = null
    @Volatile
    var serverPort: Int = 0
        private set

    override fun onCreate() {
        super.onCreate()
        createChannel()
        prefs = AppPrefs(applicationContext)
        engine = TorrentEngine(applicationContext)

        val uiModeManager = getSystemService(Context.UI_MODE_SERVICE) as UiModeManager
        val isTv = uiModeManager.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION

        server = LocalHttpServer(
            assets = assets,
            prefs = prefs,
            engine = engine,
            appContext = applicationContext,
            isTv = isTv,
            onStreamChanged = { active, title -> updateStreamNotification(active, title) }
        )
        serverPort = server.start()
        startForegroundSafe("Ready on phone & TV")
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            engine.stop()
            updateStreamNotification(false, "")
            return START_NOT_STICKY
        }
        return START_STICKY
    }

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onDestroy() {
        releaseWakeLock()
        try {
            server.stop()
        } catch (_: Exception) {
        }
        try {
            engine.shutdown()
        } catch (_: Exception) {
        }
        super.onDestroy()
    }

    private fun updateStreamNotification(active: Boolean, title: String) {
        if (active) {
            acquireWakeLock()
            val text = if (title.isNotBlank()) "Streaming: $title" else "Streaming torrent..."
            startForegroundSafe(text, showStop = true)
        } else {
            releaseWakeLock()
            startForegroundSafe("Ready", showStop = false)
        }
    }

    private fun acquireWakeLock() {
        if (wakeLock?.isHeld == true) return
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "PopcornNative::StreamLock").apply {
            setReferenceCounted(false)
            acquire(4 * 60 * 60 * 1000L) // max 4h safeguard
        }
    }

    private fun releaseWakeLock() {
        try {
            if (wakeLock?.isHeld == true) wakeLock?.release()
        } catch (_: Exception) {
        }
    }

    private fun createChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val mgr = getSystemService(NotificationManager::class.java)
            val ch = NotificationChannel(
                CHANNEL_ID,
                "Popcorn Native Streaming",
                NotificationManager.IMPORTANCE_LOW
            )
            ch.description = "Keeps local torrent streaming active during playback"
            mgr.createNotificationChannel(ch)
        }
    }

    private fun buildNotification(text: String, showStop: Boolean): Notification {
        val openIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val piFlags = PendingIntent.FLAG_UPDATE_CURRENT or
            (if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) PendingIntent.FLAG_IMMUTABLE else 0)
        val openPi = PendingIntent.getActivity(this, 0, openIntent, piFlags)

        val builder = NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle("Popcorn Native")
            .setContentText(text)
            .setSmallIcon(R.drawable.ic_launcher)
            .setContentIntent(openPi)
            .setOngoing(true)
            .setPriority(NotificationCompat.PRIORITY_LOW)

        if (showStop) {
            val stopIntent = Intent(this, StreamingService::class.java).apply { action = ACTION_STOP }
            val stopPi = PendingIntent.getService(this, 1, stopIntent, piFlags)
            builder.addAction(0, "Stop Stream", stopPi)
        }
        return builder.build()
    }

    private fun startForegroundSafe(text: String, showStop: Boolean = false) {
        val notif = buildNotification(text, showStop)
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
            } else {
                startForeground(NOTIF_ID, notif)
            }
        } catch (_: Exception) {
            val mgr = getSystemService(NotificationManager::class.java)
            mgr?.notify(NOTIF_ID, notif)
        }
    }
}
