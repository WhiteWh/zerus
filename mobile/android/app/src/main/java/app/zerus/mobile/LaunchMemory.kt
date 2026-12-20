package app.zerus.mobile

import android.content.Context
import android.content.SharedPreferences
import org.json.JSONObject

/** One computer's last New session choice. */
data class LaunchChoice(val agent:String,val account:String,val model:String)

/**
 * WhiteWh fork (owner, 2026-12-21): New session opens with the agent, account and model last created on the
 * same computer, so a phone that starts sessions on a local model server does not choose them again each time.
 * Identifiers only, never credentials; at most [LIMIT] computers are kept, the oldest dropped first.
 */
class LaunchMemory internal constructor(private val preferences:SharedPreferences) {
    constructor(context:Context) : this(context.getSharedPreferences("zerus_launch_memory",Context.MODE_PRIVATE))
    companion object {
        const val LIMIT = 64
        private const val KEY = "choices_v1"
        private fun valid(value:String,max:Int) = value.length<=max && value.none { it.isISOControl() }
        internal fun key(connection:String,computer:String) = "$connection\n$computer"
    }
    private fun all():JSONObject = try { JSONObject(preferences.getString(KEY,null) ?: "{}") } catch(_:Exception) { JSONObject() }
    @Synchronized fun read(connection:String,computer:String):LaunchChoice? {
        val row=all().optJSONObject(key(connection,computer)) ?: return null
        val agent=row.optString("agent");val account=row.optString("account");val model=row.optString("model")
        if(agent.isBlank() || !valid(agent,40) || !valid(account,80) || !valid(model,256)) return null
        return LaunchChoice(agent,account,model)
    }
    @Synchronized fun write(connection:String,computer:String,agent:String,account:String,model:String) {
        if(agent.isBlank() || !valid(agent,40) || !valid(account,80) || !valid(model,256)) return
        val choices=all()
        val key=key(connection,computer)
        choices.remove(key)
        choices.put(key,JSONObject().put("agent",agent).put("account",account).put("model",model).put("at",System.currentTimeMillis()))
        val names=choices.keys().asSequence().toList()
        if(names.size>LIMIT) names.sortedBy { choices.optJSONObject(it)?.optLong("at") ?: 0L }.take(names.size-LIMIT).forEach(choices::remove)
        preferences.edit().putString(KEY,choices.toString()).apply()
    }
}
