package com.popcornnative.app

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject

class AppPrefs(context: Context) {
    private val prefs = context.getSharedPreferences("popcorn_native_prefs", Context.MODE_PRIVATE)

    fun loadSettings(): JSONObject {
        val raw = prefs.getString("settings", null)
        val obj = try {
            if (raw.isNullOrBlank()) JSONObject() else JSONObject(raw)
        } catch (_: Exception) {
            JSONObject()
        }
        return JSONObject().apply {
            put("tmdbKey", obj.optString("tmdbKey", "").trim())
            put("torrentioBase", obj.optString("torrentioBase", "https://torrentio.strem.fun/").ifBlank { "https://torrentio.strem.fun/" })
            put("defaultPlayer", obj.optString("defaultPlayer", "internal").ifBlank { "internal" })
            put("customPlayerPath", obj.optString("customPlayerPath", "").trim())
            put("downloadDir", obj.optString("downloadDir", "").trim())
        }
    }

    fun saveSettings(input: JSONObject): JSONObject {
        val current = loadSettings()
        for (key in listOf("tmdbKey", "torrentioBase", "defaultPlayer", "customPlayerPath", "downloadDir")) {
            if (input.has(key)) {
                current.put(key, input.optString(key, "").trim())
            }
        }
        if (current.optString("torrentioBase").isBlank()) {
            current.put("torrentioBase", "https://torrentio.strem.fun/")
        }
        if (current.optString("defaultPlayer").isBlank()) {
            current.put("defaultPlayer", "internal")
        }
        prefs.edit().putString("settings", current.toString()).apply()
        return loadSettings()
    }

    fun loadState(): JSONObject {
        val raw = prefs.getString("state", null)
        val obj = try {
            if (raw.isNullOrBlank()) JSONObject() else JSONObject(raw)
        } catch (_: Exception) {
            JSONObject()
        }
        return JSONObject().apply {
            put("bookmarks", obj.optJSONArray("bookmarks") ?: JSONArray())
            put("watched", obj.optJSONArray("watched") ?: JSONArray())
        }
    }

    fun saveState(input: JSONObject): JSONObject {
        val out = JSONObject().apply {
            put("bookmarks", input.optJSONArray("bookmarks") ?: JSONArray())
            put("watched", input.optJSONArray("watched") ?: JSONArray())
        }
        prefs.edit().putString("state", out.toString()).apply()
        return out
    }
}
