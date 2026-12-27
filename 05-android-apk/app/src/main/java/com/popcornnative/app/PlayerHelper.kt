package com.popcornnative.app

import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import org.json.JSONArray
import org.json.JSONObject

object PlayerHelper {
    private data class Candidate(val id: String, val name: String, val pkg: String)

    private val candidates = listOf(
        Candidate("vlc", "VLC", "org.videolan.vlc"),
        Candidate("mpv", "mpv", "is.xyz.mpv"),
        Candidate("just", "Just Player", "com.brouken.player"),
        Candidate("mx-pro", "MX Player Pro", "com.mxtech.videoplayer.pro"),
        Candidate("mx", "MX Player", "com.mxtech.videoplayer.ad"),
        Candidate("nova", "Nova Video Player", "org.courville.nova"),
        Candidate("kodi", "Kodi", "org.xbmc.kodi")
    )

    private fun isInstalled(pm: PackageManager, pkg: String): Boolean {
        return try {
            @Suppress("DEPRECATION")
            pm.getPackageInfo(pkg, 0)
            true
        } catch (_: Exception) {
            false
        }
    }

    fun detectPlayers(context: Context, settings: JSONObject): JSONArray {
        val pm = context.packageManager
        val out = JSONArray()
        out.put(JSONObject().apply {
            put("id", "internal")
            put("name", "Internal Player (HTML5)")
            put("path", "")
        })
        for (c in candidates) {
            if (isInstalled(pm, c.pkg)) {
                out.put(JSONObject().apply {
                    put("id", c.id)
                    put("name", c.name)
                    put("path", c.pkg)
                })
            }
        }
        val customPkg = settings.optString("customPlayerPath", "").trim()
        if (customPkg.isNotEmpty() && isInstalled(pm, customPkg)) {
            out.put(JSONObject().apply {
                put("id", "custom")
                put("name", "Custom ($customPkg)")
                put("path", customPkg)
            })
        }
        out.put(JSONObject().apply {
            put("id", "chooser")
            put("name", "Android Video Chooser")
            put("path", "chooser")
        })
        return out
    }

    fun launchPlayer(
        context: Context,
        playerId: String,
        streamUrl: String,
        title: String,
        mimeType: String,
        settings: JSONObject
    ): Boolean {
        val uri = Uri.parse(streamUrl)
        val effectiveMime = if (mimeType.isNotBlank()) mimeType else "video/*"
        val viewIntent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, effectiveMime)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            putExtra("title", title)
            putExtra(Intent.EXTRA_TITLE, title)
            // VLC & MX Player extras
            putExtra("return_result", false)
            putExtra("secure_uri", false)
        }

        if (playerId == "chooser") {
            val chooser = Intent.createChooser(viewIntent, "Play with...").apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            return try {
                context.startActivity(chooser)
                true
            } catch (_: Exception) {
                false
            }
        }

        val targetPkg = if (playerId == "custom") {
            settings.optString("customPlayerPath", "").trim()
        } else {
            candidates.firstOrNull { it.id == playerId }?.pkg ?: ""
        }

        if (targetPkg.isNotEmpty()) {
            viewIntent.setPackage(targetPkg)
            if (tryStart(context, viewIntent)) return true
            // Fallback with generic video/* MIME in case the player filter rejects a specific subtype
            viewIntent.setDataAndType(uri, "video/*")
            if (tryStart(context, viewIntent)) return true
        }

        // Last resort: system chooser
        val fallback = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, "video/*")
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            putExtra("title", title)
        }
        return tryStart(
            context,
            Intent.createChooser(fallback, "Play with...").apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
        )
    }

    private fun tryStart(context: Context, intent: Intent): Boolean {
        return try {
            context.startActivity(intent)
            true
        } catch (_: Exception) {
            false
        }
    }
}
