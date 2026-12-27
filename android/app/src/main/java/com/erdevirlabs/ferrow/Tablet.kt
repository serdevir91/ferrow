package com.erdevirlabs.ferrow

import android.content.Context
import android.hardware.display.DisplayManager
import android.util.DisplayMetrics
import android.view.Display

/** On tablets and unfolded foldables Ferrow looks and works like on a computer. */
object Tablet {
    /** Android's own line between phones and tablets, in dp of the shorter side. */
    private const val MIN = 600
    /** From this width on, every button of the computer toolbar fits next to a usable address field. */
    private const val ROOMY = 720

    /** The window is big enough for the computer layout (a narrow split-screen window on a tablet is not). */
    fun window(ctx: Context): Boolean = ctx.resources.configuration.smallestScreenWidthDp >= MIN

    fun roomy(ctx: Context): Boolean = ctx.resources.configuration.screenWidthDp >= ROOMY

    /** The screen is a tablet's, however small the window is: decides which version of a site is asked for. */
    fun device(ctx: Context): Boolean {
        val d = (ctx.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager)?.getDisplay(Display.DEFAULT_DISPLAY) ?: return window(ctx)
        val m = DisplayMetrics()
        @Suppress("DEPRECATION") d.getRealMetrics(m)
        return minOf(m.widthPixels, m.heightPixels) / m.density >= MIN
    }
}
