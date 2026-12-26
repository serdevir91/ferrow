package org.rustls.platformverifier

import android.content.Context
import android.net.http.X509TrustManagerExtensions
import java.io.ByteArrayInputStream
import java.security.KeyStore
import java.security.cert.CertificateException
import java.security.cert.CertificateExpiredException
import java.security.cert.CertificateFactory
import java.security.cert.CertificateNotYetValidException
import java.security.cert.X509Certificate
import java.util.Date
import javax.net.ssl.TrustManagerFactory
import javax.net.ssl.X509TrustManager

/** Answer of [CertificateVerifier]; the Rust crate `rustls-platform-verifier` reads both fields by name. */
class VerificationResult(@JvmField val code: Int, @JvmField val message: String? = null)

/**
 * Certificate check for the Rust side (HTTPS trackers of torrents) with the phone's own certificate store. The class
 * and method names belong to the crate `rustls-platform-verifier`: do not rename. It checks the host name itself.
 */
object CertificateVerifier {
    private const val OK = 0
    private const val UNAVAILABLE = 1
    private const val EXPIRED = 2
    private const val UNKNOWN = 3
    private const val BAD_ENCODING = 5
    private const val BAD_EXTENSION = 6

    private val trust by lazy {
        val f = TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm()).apply { init(null as KeyStore?) }
        f.trustManagers.filterIsInstance<X509TrustManager>().firstOrNull()?.let { X509TrustManagerExtensions(it) }
    }

    @JvmStatic
    fun verifyCertificateChain(ctx: Context, host: String, authType: String, ekus: Array<String>, ocsp: ByteArray?, now: Long, chain: Array<ByteArray>): VerificationResult {
        val certs = try {
            val f = CertificateFactory.getInstance("X.509")
            chain.map { f.generateCertificate(ByteArrayInputStream(it)) as X509Certificate }.toTypedArray()
        } catch (e: CertificateException) { return VerificationResult(BAD_ENCODING) }
        val leaf = certs.firstOrNull() ?: return VerificationResult(BAD_ENCODING)
        try { leaf.checkValidity(Date(now)) } catch (e: CertificateExpiredException) { return VerificationResult(EXPIRED) } catch (e: CertificateNotYetValidException) { return VerificationResult(EXPIRED) }
        try {
            val uses = leaf.extendedKeyUsage
            if (uses != null && uses.none { it in ekus }) return VerificationResult(BAD_EXTENSION)
        } catch (e: CertificateException) { return VerificationResult(BAD_ENCODING) }
        val tm = try { trust } catch (e: Exception) { null } ?: return VerificationResult(UNAVAILABLE)
        return try { tm.checkServerTrusted(certs, authType, host); VerificationResult(OK) }
        catch (e: Exception) { VerificationResult(UNKNOWN, e.message ?: "not trusted") }
    }
}
