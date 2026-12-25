package rom2rust.input;

import android.app.Activity;
import android.content.Context;
import android.hardware.input.InputManager;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;

/**
 * Connects gamepad.rs to an app that has a Java or Kotlin Activity.
 * From the Activity, call start and stop in onResume and onPause, and call key and motion first in
 * dispatchKeyEvent and dispatchGenericMotionEvent. When they return true, return true.
 */
public final class GamepadBridge implements InputManager.InputDeviceListener {
    /** Implement these with your own native methods. */
    public interface Sink {
        boolean key(int device, int keyCode, boolean down);
        void axes(int device, float[] tenValues);
        void disconnect(int device);
        void releaseAll();
    }

    /** Same order as AXES in gamepad.rs. */
    private static final int[] AXES = {
        MotionEvent.AXIS_X, MotionEvent.AXIS_Y, MotionEvent.AXIS_Z, MotionEvent.AXIS_RZ, MotionEvent.AXIS_HAT_X, MotionEvent.AXIS_HAT_Y,
        MotionEvent.AXIS_LTRIGGER, MotionEvent.AXIS_RTRIGGER, MotionEvent.AXIS_BRAKE, MotionEvent.AXIS_GAS };

    private final InputManager manager;
    private final Sink sink;

    public GamepadBridge(Activity activity, Sink sink) {
        this.manager = (InputManager) activity.getSystemService(Context.INPUT_SERVICE);
        this.sink = sink;
    }

    public void start() { manager.registerInputDeviceListener(this, null); }
    public void stop() { manager.unregisterInputDeviceListener(this); sink.releaseAll(); }

    private static boolean isController(int source) {
        return (source & InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD
            || (source & InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK
            || (source & InputDevice.SOURCE_DPAD) == InputDevice.SOURCE_DPAD;
    }

    public boolean key(KeyEvent e) {
        if (!isController(e.getSource()) || e.getAction() == KeyEvent.ACTION_MULTIPLE) return false;
        return sink.key(e.getDeviceId(), e.getKeyCode(), e.getAction() == KeyEvent.ACTION_DOWN);
    }

    public boolean motion(MotionEvent e) {
        if (!isController(e.getSource()) || e.getAction() != MotionEvent.ACTION_MOVE) return false;
        float[] v = new float[AXES.length];
        for (int i = 0; i < v.length; i++) v[i] = e.getAxisValue(AXES[i]);
        sink.axes(e.getDeviceId(), v);
        return true;
    }

    @Override public void onInputDeviceRemoved(int id) { sink.disconnect(id); }
    @Override public void onInputDeviceAdded(int id) { }
    @Override public void onInputDeviceChanged(int id) { }
}
