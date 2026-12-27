package com.popcornnative.app

import android.content.Context
import org.json.JSONObject
import org.libtorrent4j.Priority
import org.libtorrent4j.SessionHandle
import org.libtorrent4j.SessionManager
import org.libtorrent4j.SessionParams
import org.libtorrent4j.SettingsPack
import org.libtorrent4j.TorrentFlags
import org.libtorrent4j.TorrentHandle
import org.libtorrent4j.TorrentInfo
import org.libtorrent4j.swig.settings_pack
import java.io.File
import java.net.URLEncoder
import java.util.Locale
import java.util.concurrent.atomic.AtomicLong

class TorrentEngine(private val context: Context) {
    data class StreamMeta(
        val token: Long,
        val magnet: String,
        val title: String,
        val fileIndex: Int,
        val filePath: String,
        val fileName: String,
        val fileLength: Long,
        val fileOffset: Long,
        val pieceLength: Int,
        val numPieces: Int
    )

    private val videoExts = listOf(".mkv", ".mp4", ".m4v", ".avi", ".mov", ".wmv", ".webm")
    private val lock = Any()
    private val tokenCounter = AtomicLong(0)

    private var session: SessionManager? = null
    private var activeHandle: TorrentHandle? = null
    @Volatile
    private var activeMeta: StreamMeta? = null
    @Volatile
    private var statusText: String = "Idle"

    private fun ensureSession(): SessionManager {
        synchronized(lock) {
            session?.let { return it }
            val pack = SettingsPack()
                .setString(settings_pack.string_types.listen_interfaces.swigValue(), "0.0.0.0:0,[::]:0")
                .setBoolean(settings_pack.bool_types.enable_dht.swigValue(), true)
                .setBoolean(settings_pack.bool_types.enable_lsd.swigValue(), true)
                .setBoolean(settings_pack.bool_types.enable_upnp.swigValue(), true)
                .setBoolean(settings_pack.bool_types.enable_natpmp.swigValue(), true)
            val sm = SessionManager()
            sm.start(SessionParams(pack))
            session = sm
            return sm
        }
    }

    fun isActiveToken(token: Long): Boolean {
        val m = activeMeta ?: return false
        return m.token == token
    }

    fun currentStreamMeta(): StreamMeta? = activeMeta

    fun reuseIfActive(magnet: String, port: Int): JSONObject? {
        val m = activeMeta ?: return null
        val h = activeHandle ?: return null
        if (m.magnet == magnet && h.isValid && port > 0) {
            val encoded = URLEncoder.encode(m.fileName, "UTF-8").replace("+", "%20")
            val url = "http://127.0.0.1:$port/stream/${m.fileIndex}/$encoded"
            return JSONObject()
                .put("streamUrl", url)
                .put("fileName", m.fileName)
                .put("size", m.fileLength)
        }
        return null
    }

    fun stop() {
        val toRemove: Pair<SessionManager?, TorrentHandle?>
        synchronized(lock) {
            tokenCounter.incrementAndGet()
            activeMeta = null
            statusText = "Stopped"
            toRemove = session to activeHandle
            activeHandle = null
        }
        val (sm, th) = toRemove
        if (sm != null && th != null) {
            try {
                if (th.isValid) {
                    sm.remove(th, SessionHandle.DELETE_FILES)
                }
            } catch (_: Exception) {
            }
        }
    }

    fun shutdown() {
        stop()
        val sm = synchronized(lock) {
            val s = session
            session = null
            s
        }
        try {
            sm?.stop()
        } catch (_: Exception) {
        }
    }

    fun start(
        magnet: String,
        title: String,
        preferredFile: String,
        downloadDir: String,
        port: Int
    ): JSONObject {
        stop()
        val myToken = synchronized(lock) {
            val t = tokenCounter.incrementAndGet()
            statusText = "Fetching metadata..."
            t
        }

        val sm = ensureSession()
        val saveDir = if (downloadDir.isNotBlank()) {
            File(downloadDir)
        } else {
            File(context.cacheDir, "streams")
        }
        if (!saveDir.exists()) saveDir.mkdirs()

        val metaTempDir = File(context.cacheDir, "meta").apply { mkdirs() }
        val metaBytes = sm.fetchMagnet(magnet, 45, metaTempDir)
            ?: throw IllegalStateException("Timed out waiting for torrent metadata (check seeders/network)")

        if (tokenCounter.get() != myToken) {
            throw IllegalStateException("Stream cancelled")
        }

        val ti = TorrentInfo.bdecode(metaBytes)
        val files = ti.files()
        val numFiles = files.numFiles()
        if (numFiles <= 0) {
            throw IllegalStateException("Torrent contains no files")
        }

        val prefNorm = preferredFile.replace('\\', '/').lowercase(Locale.US)
        var chosenIdx = 0
        var bestSize = -1L
        var matched = false
        for (i in 0 until numFiles) {
            val fp = files.filePath(i).replace('\\', '/')
            val fl = files.fileSize(i)
            val low = fp.lowercase(Locale.US)
            if (prefNorm.isNotEmpty() && low.endsWith(prefNorm)) {
                chosenIdx = i
                bestSize = fl
                matched = true
                break
            }
            if (videoExts.any { low.endsWith(it) } && fl > bestSize) {
                chosenIdx = i
                bestSize = fl
            }
        }
        if (!matched && bestSize < 0L) {
            for (i in 0 until numFiles) {
                val fl = files.fileSize(i)
                if (fl > bestSize) {
                    chosenIdx = i
                    bestSize = fl
                }
            }
        }

        val prios = Array(numFiles) { idx ->
            if (idx == chosenIdx) Priority.TOP_PRIORITY else Priority.IGNORE
        }
        sm.download(ti, saveDir, null, prios, null, TorrentFlags.SEQUENTIAL_DOWNLOAD)
        val th = sm.find(ti.infoHash())
            ?: throw IllegalStateException("Failed to attach torrent handle")

        th.resume()
        th.prioritizeFiles(prios)

        val pieceLen = ti.pieceLength()
        val numPieces = ti.numPieces()
        val fileLen = files.fileSize(chosenIdx)
        val fileOff = files.fileOffset(chosenIdx)
        val req = files.mapFile(chosenIdx, 0L, minOf(fileLen, maxOf(1, pieceLen).toLong()).toInt())
        val firstPiece = req.piece()
        val boostEnd = minOf(numPieces - 1, firstPiece + 12)
        for (p in firstPiece..boostEnd) {
            try {
                th.piecePriority(p, Priority.TOP_PRIORITY)
                th.setPieceDeadline(p, (p - firstPiece) * 150)
            } catch (_: Exception) {
            }
        }

        val relPath = files.filePath(chosenIdx)
        val fullFile = File(saveDir, relPath)
        val fileName = fullFile.name
        val meta = StreamMeta(
            token = myToken,
            magnet = magnet,
            title = title,
            fileIndex = chosenIdx,
            filePath = fullFile.absolutePath,
            fileName = fileName,
            fileLength = fileLen,
            fileOffset = fileOff,
            pieceLength = pieceLen,
            numPieces = numPieces
        )

        synchronized(lock) {
            if (tokenCounter.get() != myToken) {
                try {
                    sm.remove(th, SessionHandle.DELETE_FILES)
                } catch (_: Exception) {
                }
                throw IllegalStateException("Stream cancelled")
            }
            activeHandle = th
            activeMeta = meta
            statusText = "Buffering..."
        }

        val encoded = URLEncoder.encode(fileName, "UTF-8").replace("+", "%20")
        return JSONObject()
            .put("streamUrl", "http://127.0.0.1:$port/stream/$chosenIdx/$encoded")
            .put("fileName", fileName)
            .put("size", fileLen)
    }

    fun getStatus(): JSONObject {
        val m = activeMeta
        val th = activeHandle
        if (m == null || th == null || !th.isValid) {
            return JSONObject()
                .put("active", false)
                .put("status", "Idle")
                .put("progress", 0)
                .put("downloadRate", 0)
                .put("peers", 0)
        }
        return try {
            val st = th.status()
            val pct = (st.progress() * 100.0).coerceIn(0.0, 100.0)
            JSONObject()
                .put("active", true)
                .put("status", if (pct > 2.0) "Streaming" else statusText)
                .put("progress", Math.round(pct * 100.0) / 100.0)
                .put("downloadRate", st.downloadRate().toLong())
                .put("peers", st.numPeers())
                .put("seeds", st.numSeeds())
                .put("title", m.title)
        } catch (_: Exception) {
            JSONObject()
                .put("active", false)
                .put("status", "Idle")
                .put("progress", 0)
                .put("downloadRate", 0)
                .put("peers", 0)
        }
    }

    fun waitForBytes(token: Long, start: Long, length: Int, timeoutMs: Long): Boolean {
        val m = activeMeta ?: return false
        val th = activeHandle ?: return false
        if (m.token != token || !th.isValid || m.pieceLength <= 0) return false

        val pl = m.pieceLength.toLong()
        val absStart = m.fileOffset + start
        val absEnd = m.fileOffset + maxOf(start, start + length.toLong() - 1L)
        val pStart = (absStart / pl).toInt().coerceIn(0, m.numPieces - 1)
        val pEnd = (absEnd / pl).toInt().coerceIn(pStart, m.numPieces - 1)
        val aheadEnd = minOf(m.numPieces - 1, pEnd + 8)

        for (p in pStart..aheadEnd) {
            try {
                if (!th.havePiece(p)) {
                    th.piecePriority(p, Priority.TOP_PRIORITY)
                    th.setPieceDeadline(p, maxOf(0, (p - pStart) * 120))
                }
            } catch (_: Exception) {
            }
        }

        val deadline = System.currentTimeMillis() + timeoutMs
        while (System.currentTimeMillis() < deadline) {
            if (!isActiveToken(token) || !th.isValid) return false
            var allHave = true
            for (p in pStart..pEnd) {
                try {
                    if (!th.havePiece(p)) {
                        allHave = false
                        break
                    }
                } catch (_: Exception) {
                    return false
                }
            }
            if (allHave) return true
            try {
                Thread.sleep(150)
            } catch (_: InterruptedException) {
                return false
            }
        }
        return false
    }
}
