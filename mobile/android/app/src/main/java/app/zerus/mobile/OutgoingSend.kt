package app.zerus.mobile

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.json.JSONObject

/**
 * The outbox send entry: one attempt, one settlement (zerus-a4mub.6/.21).
 * [submit] receives the same [SendAttempt] the settlement reads, so a call site
 * cannot drop or replace the transport evidence: the evidence is required by
 * type all the way to the mutation POST, and a missing wiring fails to compile.
 */
internal class OutgoingSend(
    private val attempt: SendAttempt,
    private val submit: suspend (SendAttempt) -> JSONObject,
    private val await: suspend (JSONObject) -> JSONObject,
    private val settle: suspend (JSONObject) -> Unit,
    private val failed: suspend (status: String, message: String) -> Unit,
    private val release: suspend () -> Unit,
    private val timeoutMillis: Long = 45_000,
    private val prepareAttachments: (suspend () -> Unit)? = null,
    private val preparationMillis: Long = 45_000,
) {
    suspend fun run() {
        var rejected: RelayException? = null
        try {
            // Preparation has no transport authority. A slow file read must
            // not consume the receipt budget or mark the mutation enqueued.
            prepareAttachments?.let { prepare -> withTimeout(preparationMillis) { prepare() } }
            settle(withTimeout(timeoutMillis) {
                val initial = try { submit(attempt) }
                catch (e: RelayException) { if (e.rejectsMutation) rejected = e; throw e }
                await(initial)
            })
        } catch (e: Exception) {
            // Positive transport evidence decides the settlement: a failure
            // before the mutation request was enqueued is Not sent, and once it
            // may have left the phone a lost response, timeout or cancellation
            // stays unknown with the same request identity.
            val status = SendSettlement.status(attempt.stage, rejected)
            if (status == "failed" && attempt.stage == TransportStage.Local) {
                // No mutation marker exists: release exactly this send's sealed
                // reservation so a prepared resend cannot accumulate copies.
                // A marked request keeps its reservation as unknown evidence.
                runCatching { withContext(NonCancellable) { release() } }
            }
            failed(status, SendSettlement.message(attempt.stage, rejected, SendSettlement.localReason(e)))
            if (e is CancellationException && e !is TimeoutCancellationException) throw e
        }
    }
}

/** The outbox mutation POST. The attempt evidence is required by type (zerus-a4mub.21). */
internal suspend fun submitOutgoing(api: RelayApi, connection: Connection, target: Target, payload: JSONObject, id: String,
    attempt: SendAttempt, nativeIntent:NativeSendIntent?=null): JSONObject =
    if(nativeIntent==null) api.submit(connection,target,"send",payload,id,attempt)
    else api.submit(connection,target,NativeSendOutcome.send,NativeSendOutcome.request(id,nativeIntent,payload),id,attempt)
