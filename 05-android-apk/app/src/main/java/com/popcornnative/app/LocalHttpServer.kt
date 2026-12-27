package com.popcornnative.app

import android.content.res.AssetManager
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.OutputStream
import java.io.RandomAccessFile
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.URLDecoder
import java.nio.charset.StandardCharsets
import java.util.Locale
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

class LocalHttpServer(
    private val assets: AssetManager,
    private val prefs: AppPrefs,
    private val engine: TorrentEngine,
    private val appContext: android.content.Context,
    private val isTv: Boolean,
    private val onStreamChanged: (Boolean, String) -> Unit
) {
    private val running = AtomicBoolean(false)
    private val pool = Executors.newCachedThreadPool()
    private var serverSocket: ServerSocket? = null
    @Volatile
    var port: Int = 0
        private set

    fun start(): Int {
        if (running.get() && port > 0) return port
        val ss = ServerSocket(0, 64, InetAddress.getByName("127.0.0.1"))
        serverSocket = ss
        port = ss.localPort
        running.set(true)
        pool.execute {
            while (running.get()) {
                val client = try {
                    ss.accept()
                } catch (_: Exception) {
                    break
                }
                pool.execute { handleClient(client) }
            }
        }
        return port
    }

    fun stop() {
        running.set(false)
        try {
            serverSocket?.close()
        } catch (_: Exception) {
        }
        serverSocket = null
    }

    private fun handleClient(socket: Socket) {
        socket.use { sock ->
            try {
                sock.soTimeout = 30_000
                val input = BufferedInputStream(sock.getInputStream())
                val out = BufferedOutputStream(sock.getOutputStream())

                val requestLine = readLine(input) ?: return
                val parts = requestLine.split(" ")
                if (parts.size < 2) return
                val method = parts[0].uppercase(Locale.US)
                val rawTarget = parts[1]

                val headers = HashMap<String, String>()
                while (true) {
                    val line = readLine(input) ?: break
                    if (line.isEmpty()) break
                    val idx = line.indexOf(':')
                    if (idx > 0) {
                        headers[line.substring(0, idx).trim().lowercase(Locale.US)] =
                            line.substring(idx + 1).trim()
                    }
                }

                val path = rawTarget.substringBefore('?')
                if (method == "POST") {
                    val len = headers["content-length"]?.toIntOrNull() ?: 0
                    val bodyBytes = readFixed(input, len)
                    handlePost(path, String(bodyBytes, StandardCharsets.UTF_8), out)
                } else if (method == "GET" || method == "HEAD") {
                    handleGetOrHead(path, method == "HEAD", headers, out)
                } else {
                    sendJson(out, 405, JSONObject().put("error", "Method not allowed"))
                }
                out.flush()
            } catch (_: Exception) {
                // Client disconnected mid-stream (common when video players seek)
            }
        }
    }

    private fun handleGetOrHead(
        path: String,
        isHead: Boolean,
        headers: Map<String, String>,
        out: OutputStream
    ) {
        when {
            path == "/api/health" -> {
                val res = JSONObject()
                    .put("ok", true)
                    .put("appName", "Popcorn Native (Android Phone & TV)")
                    .put("engine", "libtorrent4j")
                sendJson(out, 200, res, isHead)
            }
            path == "/api/settings" -> sendJson(out, 200, prefs.loadSettings(), isHead)
            path == "/api/players" -> {
                val res = JSONObject().put("players", PlayerHelper.detectPlayers(appContext, prefs.loadSettings()))
                sendJson(out, 200, res, isHead)
            }
            path == "/api/state" -> sendJson(out, 200, prefs.loadState(), isHead)
            path == "/api/stream-status" -> sendJson(out, 200, engine.getStatus(), isHead)
            path.startsWith("/stream/") -> handleStream(isHead, headers, out)
            path == "/android.css" -> serveAsset("android.css", "text/css; charset=utf-8", isHead, out)
            path == "/tv-nav.js" -> serveAsset("tv-nav.js", "application/javascript; charset=utf-8", isHead, out)
            path == "/" || path == "/index.html" -> serveInjectedIndex(isHead, out)
            else -> {
                val clean = path.trimStart('/')
                if (clean.contains("..") || clean.isEmpty()) {
                    sendJson(out, 403, JSONObject().put("error", "Forbidden"), isHead)
                    return
                }
                val mime = guessMime(clean)
                serveAsset("shared-ui/$clean", mime, isHead, out)
            }
        }
    }

    private fun handlePost(path: String, body: String, out: OutputStream) {
        val json = try {
            if (body.isBlank()) JSONObject() else JSONObject(body)
        } catch (e: Exception) {
            sendJson(out, 400, JSONObject().put("error", "Invalid JSON: ${e.message}"))
            return
        }

        when (path) {
            "/api/settings" -> sendJson(out, 200, prefs.saveSettings(json))
            "/api/state" -> sendJson(out, 200, prefs.saveState(json))
            "/api/stop" -> {
                engine.stop()
                onStreamChanged(false, "")
                sendJson(out, 200, JSONObject().put("ok", true))
            }
            "/api/play" -> handlePlay(json, out)
            else -> sendJson(out, 404, JSONObject().put("error", "Not found"))
        }
    }

    private fun handlePlay(json: JSONObject, out: OutputStream) {
        val magnet = json.optString("magnet", "").trim()
        val title = json.optString("title", "Stream").trim().ifEmpty { "Stream" }
        val preferredFile = json.optString("preferredFile", "").trim()
        val player = json.optString("player", "internal").trim().ifEmpty { "internal" }
        val settings = prefs.loadSettings()

        if (magnet.isEmpty()) {
            sendJson(out, 400, JSONObject().put("error", "Missing magnet URI"))
            return
        }

        try {
            // Reuse active stream instantly when switching from internal to external player
            val existing = engine.reuseIfActive(magnet, port)
            val res = if (player != "internal" && existing != null) {
                existing
            } else {
                engine.start(magnet, title, preferredFile, settings.optString("downloadDir", ""), port)
            }
            val streamUrl = res.getString("streamUrl")
            val mimeType = guessMime(res.optString("fileName", ""))
            onStreamChanged(true, title)

            if (player != "internal") {
                val ok = PlayerHelper.launchPlayer(appContext, player, streamUrl, title, mimeType, settings)
                if (!ok) {
                    sendJson(out, 400, JSONObject().put("error", "No external video player found"))
                    return
                }
            }
            res.put("ok", true)
            res.put("player", player)
            sendJson(out, 200, res)
        } catch (e: Exception) {
            onStreamChanged(false, "")
            sendJson(out, 500, JSONObject().put("error", e.message ?: "Failed to start stream"))
        }
    }

    private fun handleStream(isHead: Boolean, headers: Map<String, String>, out: OutputStream) {
        val meta = engine.currentStreamMeta()
        if (meta == null || meta.fileLength <= 0L) {
            sendJson(out, 404, JSONObject().put("error", "No active stream"), isHead)
            return
        }

        val total = meta.fileLength
        var start = 0L
        var end = total - 1L
        var status = 200
        val rangeHdr = headers["range"]
        if (rangeHdr != null && rangeHdr.startsWith("bytes=")) {
            val spec = rangeHdr.substring(6).substringBefore(',').trim()
            val dash = spec.indexOf('-')
            if (dash >= 0) {
                val sPart = spec.substring(0, dash).trim()
                val ePart = spec.substring(dash + 1).trim()
                if (sPart.isNotEmpty()) {
                    start = sPart.toLongOrNull() ?: 0L
                }
                if (ePart.isNotEmpty()) {
                    val parsedEnd = ePart.toLongOrNull() ?: (total - 1L)
                    if (sPart.isEmpty()) {
                        start = maxOf(0L, total - parsedEnd)
                    } else {
                        end = minOf(total - 1L, parsedEnd)
                    }
                }
                if (start >= total || start > end) {
                    val resp = "HTTP/1.1 416 Range Not Satisfiable\r\n" +
                        "Content-Range: bytes */$total\r\n" +
                        "Connection: close\r\n\r\n"
                    out.write(resp.toByteArray(StandardCharsets.US_ASCII))
                    return
                }
                status = 206
            }
        }

        val contentLen = end - start + 1L
        val mime = guessMime(meta.filePath)
        val statusText = if (status == 206) "Partial Content" else "OK"
        val hdr = StringBuilder()
            .append("HTTP/1.1 $status $statusText\r\n")
            .append("Content-Type: $mime\r\n")
            .append("Accept-Ranges: bytes\r\n")
            .append("Content-Length: $contentLen\r\n")
            .append("Cache-Control: no-store\r\n")
            .append("Connection: close\r\n")
        if (status == 206) {
            hdr.append("Content-Range: bytes $start-$end/$total\r\n")
        }
        hdr.append("\r\n")
        out.write(hdr.toString().toByteArray(StandardCharsets.US_ASCII))
        out.flush()
        if (isHead) return

        val chunkSize = 256 * 1024
        val buf = ByteArray(chunkSize)
        var pos = start
        val file = File(meta.filePath)
        while (pos <= end && engine.isActiveToken(meta.token)) {
            val toRead = minOf(chunkSize.toLong(), end - pos + 1L).toInt()
            if (!engine.waitForBytes(meta.token, pos, toRead, 30_000L)) break
            if (!file.exists()) break
            val read = try {
                RandomAccessFile(file, "r").use { raf ->
                    raf.seek(pos)
                    raf.read(buf, 0, toRead)
                }
            } catch (_: Exception) {
                -1
            }
            if (read <= 0) break
            out.write(buf, 0, read)
            out.flush()
            pos += read
        }
    }

    private fun serveInjectedIndex(isHead: Boolean, out: OutputStream) {
        val raw = try {
            assets.open("shared-ui/index.html").use { it.readBytes() }
        } catch (_: Exception) {
            sendJson(out, 404, JSONObject().put("error", "shared-ui/index.html missing"), isHead)
            return
        }
        val html = String(raw, StandardCharsets.UTF_8)
            .replace("</head>", "  <link rel=\"stylesheet\" href=\"/android.css\">\n</head>")
            .replace(
                "</body>",
                "  <script>window.__IS_ANDROID__=true;window.__IS_TV__=$isTv;</script>\n  <script src=\"/tv-nav.js\"></script>\n</body>"
            )
        sendBytes(out, 200, "text/html; charset=utf-8", html.toByteArray(StandardCharsets.UTF_8), isHead)
    }

    private fun serveAsset(assetPath: String, contentType: String, isHead: Boolean, out: OutputStream) {
        val bytes = try {
            assets.open(assetPath).use { it.readBytes() }
        } catch (_: Exception) {
            sendJson(out, 404, JSONObject().put("error", "Not found: $assetPath"), isHead)
            return
        }
        sendBytes(out, 200, contentType, bytes, isHead)
    }

    private fun sendJson(out: OutputStream, code: Int, json: JSONObject, isHead: Boolean = false) {
        sendBytes(
            out,
            code,
            "application/json; charset=utf-8",
            json.toString().toByteArray(StandardCharsets.UTF_8),
            isHead,
            extraHeaders = "Cache-Control: no-store\r\n"
        )
    }

    private fun sendBytes(
        out: OutputStream,
        code: Int,
        contentType: String,
        bytes: ByteArray,
        isHead: Boolean,
        extraHeaders: String = ""
    ) {
        val reason = when (code) {
            200 -> "OK"
            400 -> "Bad Request"
            403 -> "Forbidden"
            404 -> "Not Found"
            405 -> "Method Not Allowed"
            else -> "Internal Server Error"
        }
        val hdr = "HTTP/1.1 $code $reason\r\n" +
            "Content-Type: $contentType\r\n" +
            "Content-Length: ${bytes.size}\r\n" +
            extraHeaders +
            "Connection: close\r\n\r\n"
        out.write(hdr.toByteArray(StandardCharsets.US_ASCII))
        if (!isHead) {
            out.write(bytes)
        }
    }

    private fun guessMime(path: String): String {
        val low = URLDecoder.decode(path, "UTF-8").lowercase(Locale.US)
        return when {
            low.endsWith(".html") -> "text/html; charset=utf-8"
            low.endsWith(".css") -> "text/css; charset=utf-8"
            low.endsWith(".js") -> "application/javascript; charset=utf-8"
            low.endsWith(".json") -> "application/json; charset=utf-8"
            low.endsWith(".svg") -> "image/svg+xml"
            low.endsWith(".png") -> "image/png"
            low.endsWith(".jpg") || low.endsWith(".jpeg") -> "image/jpeg"
            low.endsWith(".mkv") -> "video/x-matroska"
            low.endsWith(".mp4") || low.endsWith(".m4v") -> "video/mp4"
            low.endsWith(".webm") -> "video/webm"
            low.endsWith(".avi") -> "video/x-msvideo"
            low.endsWith(".mov") -> "video/quicktime"
            else -> "application/octet-stream"
        }
    }

    private fun readLine(input: BufferedInputStream): String? {
        val baos = ByteArrayOutputStream()
        var prev = -1
        while (true) {
            val b = input.read()
            if (b == -1) return if (baos.size() == 0) null else baos.toString("ISO-8859-1")
            if (b == '\n'.code) {
                val str = baos.toString("ISO-8859-1")
                return if (prev == '\r'.code && str.isNotEmpty()) str.dropLast(1) else str
            }
            baos.write(b)
            prev = b
        }
    }

    private fun readFixed(input: BufferedInputStream, length: Int): ByteArray {
        if (length <= 0) return ByteArray(0)
        val out = ByteArray(length)
        var readTotal = 0
        while (readTotal < length) {
            val n = input.read(out, readTotal, length - readTotal)
            if (n <= 0) break
            readTotal += n
        }
        return if (readTotal == length) out else out.copyOf(readTotal)
    }
}
