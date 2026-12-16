package app.ferrodeck

import android.app.Application

class FerroDeckApp : Application() {
    override fun onCreate() {
        super.onCreate()
        System.loadLibrary("ferrodeck_ffi")
        initializeAudio()
    }

    private external fun initializeAudio()
}
