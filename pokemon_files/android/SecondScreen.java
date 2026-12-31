package rom2rust.game;

import android.app.Activity;
import android.app.Presentation;
import android.content.Context;
import android.content.pm.PackageManager;
import android.hardware.display.DisplayManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.Display;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.WindowManager;

/** Shows the companion on the second display, if there is one. Drawing and touch are in pokemon/second.rs. */
public final class SecondScreen implements DisplayManager.DisplayListener {
    static native void surface(Surface surface, int width, int height);
    static native void touch(int what, float x, float y);

    private final Activity activity;
    private final DisplayManager displays;
    private Window window;

    public SecondScreen(Activity activity) {
        this.activity = activity;
        displays = (DisplayManager) activity.getSystemService(Context.DISPLAY_SERVICE);
        try {
            // Android has loaded the library for the game already. This tells it that this class's functions are in it too.
            Bundle data = activity.getPackageManager().getActivityInfo(activity.getComponentName(), PackageManager.GET_META_DATA).metaData;
            System.loadLibrary(data.getString("android.app.lib_name"));
        } catch (PackageManager.NameNotFoundException e) { throw new IllegalStateException(e); }
    }

    public void start() { displays.registerDisplayListener(this, new Handler(Looper.getMainLooper())); look(); }
    public void stop() { displays.unregisterDisplayListener(this); close(); }

    private void look() {
        Display[] found = displays.getDisplays(DisplayManager.DISPLAY_CATEGORY_PRESENTATION);
        Display here = activity.getWindowManager().getDefaultDisplay();
        for (Display d : found) {
            if (d.getDisplayId() == here.getDisplayId() || window != null) continue;
            window = new Window(activity, d);
            try { window.show(); } catch (WindowManager.InvalidDisplayException e) { window = null; } // it went away in this moment
        }
    }
    private void close() { if (window != null) { window.dismiss(); window = null; } }

    @Override public void onDisplayAdded(int id) { look(); }
    @Override public void onDisplayChanged(int id) { }
    @Override public void onDisplayRemoved(int id) { if (window != null && window.getDisplay().getDisplayId() == id) close(); }

    private static final class Window extends Presentation implements SurfaceHolder.Callback {
        Window(Context context, Display display) { super(context, display, android.R.style.Theme_DeviceDefault_NoActionBar_Fullscreen); }
        @Override protected void onCreate(Bundle state) {
            super.onCreate(state);
            // The buttons stay with the game: this window only takes touches.
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE | WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            SurfaceView view = new SurfaceView(getContext());
            view.getHolder().addCallback(this);
            view.setOnTouchListener((v, e) -> {
                int what = e.getActionMasked();
                if (what <= MotionEvent.ACTION_CANCEL) touch(what, e.getX(), e.getY());
                return true;
            });
            setContentView(view);
        }
        @Override public void surfaceCreated(SurfaceHolder holder) { }
        @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) { surface(holder.getSurface(), width, height); }
        @Override public void surfaceDestroyed(SurfaceHolder holder) { surface(null, 0, 0); }
    }
}
