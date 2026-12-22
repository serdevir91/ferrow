package com.erdevirlabs.ferrow

import android.graphics.Color
import android.os.Bundle
import android.os.CancellationSignal
import android.os.ParcelFileDescriptor
import android.print.PageRange
import android.print.PrintAttributes
import android.print.PrintDocumentAdapter
import android.webkit.WebView

/**
 * Prints a page on white. WebView draws its own background color, which is dark in Ferrow's dark themes, behind the
 * page in the print too; so it is white while the print screen is open and [screen] again afterwards.
 */
class WhitePaper(private val view: WebView, name: String, private val screen: Int) : PrintDocumentAdapter() {
    private val real = view.createPrintDocumentAdapter(name)

    override fun onStart() { view.setBackgroundColor(Color.WHITE); real.onStart() }

    override fun onLayout(old: PrintAttributes?, new: PrintAttributes?, cancel: CancellationSignal?, done: LayoutResultCallback?, extras: Bundle?) =
        real.onLayout(old, new, cancel, done, extras)

    override fun onWrite(pages: Array<out PageRange>?, to: ParcelFileDescriptor?, cancel: CancellationSignal?, done: WriteResultCallback?) =
        real.onWrite(pages, to, cancel, done)

    override fun onFinish() { real.onFinish(); view.setBackgroundColor(screen) }
}
