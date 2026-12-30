package org.rom2rust.azaharprobe;

import android.app.Activity;
import android.content.Intent;
import android.graphics.Bitmap;
import android.media.*;
import android.net.Uri;
import android.os.Bundle;
import android.view.*;
import android.widget.*;
import java.io.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.*;

public final class Player extends Activity {
    static { System.loadLibrary("azahar_libretro"); System.loadLibrary("bridge"); }
    private static native boolean open(String path);
    private static native int step(int keys,int[] pixels,short[] audio);
    private static native void finishCore();
    private static final ExecutorService worker=Executors.newSingleThreadExecutor();
    private final AtomicInteger epoch=new AtomicInteger();
    private volatile boolean paused;
    private volatile int keys;
    private TextView status;
    private ImageView screen;
    private final Bitmap bitmap=Bitmap.createBitmap(400,480,Bitmap.Config.ARGB_8888);

    @Override public void onCreate(Bundle b) {
        super.onCreate(b);
        LinearLayout layout=new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        layout.setBackgroundColor(0xff101823);
        layout.setPadding(24,24,24,24);
        layout.setOnApplyWindowInsetsListener((v,i)->{
            v.setPadding(24+i.getSystemWindowInsetLeft(),24+i.getSystemWindowInsetTop(),
                24+i.getSystemWindowInsetRight(),24+i.getSystemWindowInsetBottom());
            return i;
        });
        status=new TextView(this);
        status.setTextSize(17);
        status.setTextColor(0xff65e4c1);
        status.setText("Azahar Rust  /  Experimental interpreter");
        layout.addView(status);
        screen=new ImageView(this);
        screen.setImageBitmap(bitmap);
        screen.setScaleType(ImageView.ScaleType.FIT_CENTER);
        layout.addView(screen,new LinearLayout.LayoutParams(-1,0,1));
        LinearLayout actions=new LinearLayout(this);
        Button fixture=new Button(this), pick=new Button(this);
        fixture.setText("Run probe");
        fixture.setOnClickListener(v->play(null));
        pick.setText("Open 3DSX");
        pick.setOnClickListener(v->startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT)
            .addCategory(Intent.CATEGORY_OPENABLE).setType("*/*"),1));
        actions.addView(fixture,new LinearLayout.LayoutParams(0,-2,1));
        actions.addView(pick,new LinearLayout.LayoutParams(0,-2,1));
        layout.addView(actions);
        setContentView(layout);
        if(getIntent().getBooleanExtra("probe",false)) play(null);
    }

    @Override protected void onActivityResult(int request,int result,Intent data){
        super.onActivityResult(request,result,data);
        if(request==1 && result==RESULT_OK && data!=null && data.getData()!=null) play(data.getData());
    }
    private void play(Uri uri) {
        final int id=epoch.incrementAndGet();
        status.setText("Loading…");
        worker.execute(()->{
            AudioTrack track=null;
            try {
                File file=new File(getCacheDir(),"program.3dsx");
                try(InputStream in=uri==null?getAssets().open("probe.3dsx"):getContentResolver().openInputStream(uri);
                    FileOutputStream out=new FileOutputStream(file)) {
                    byte[] buf=new byte[65536];
                    int total=0;
                    for(int n;(n=in.read(buf))!=-1;){
                        total+=n;
                        if(total>64*1024*1024) throw new IOException("Image exceeds 64 MiB");
                        out.write(buf,0,n);
                    }
                }
                try(DataInputStream in=new DataInputStream(new FileInputStream(file))){
                    if(in.readInt()!=0x33445358) throw new IOException("Select a 3DSX file");
                }
                if(!open(file.getPath())) throw new IOException("3DSX load failed");
                int[] pixels=new int[400*480];
                short[] audio=new short[4096];
                track=new AudioTrack(AudioManager.STREAM_MUSIC,32728,AudioFormat.CHANNEL_OUT_STEREO,
                    AudioFormat.ENCODING_PCM_16BIT,Math.max(16384,AudioTrack.getMinBufferSize(32728,
                    AudioFormat.CHANNEL_OUT_STEREO,AudioFormat.ENCODING_PCM_16BIT)),AudioTrack.MODE_STREAM);
                track.play();
                AtomicBoolean pending=new AtomicBoolean();
                for(int frame=1;id==epoch.get();){
                    if(paused){Thread.sleep(50);continue;}
                    int n=step(keys,pixels,audio);
                    if(n<0) throw new IOException("No picture received");
                    if(n>0) track.write(audio,0,n);
                    final int now=frame++;
                    if(!pending.getAndSet(true)){
                        int[] display=pixels.clone();
                        runOnUiThread(()->{
                            if(epoch.get()==id){
                                bitmap.setPixels(display,0,400,0,0,400,480);
                                screen.invalidate();
                                status.setText((uri==null?"Probe":"3DSX")+"  /  Frame "+now+"  /  "+n/2+" stereo samples");
                            }
                            pending.set(false);
                        });
                    }
                }
            }catch(Exception e){runOnUiThread(()->{if(epoch.get()==id)status.setText(e.getMessage());});}
            finally{if(track!=null)track.release();finishCore();}
        });
    }
    @Override public boolean dispatchKeyEvent(KeyEvent e){
        int[] map={97,100,109,108,19,20,21,22,96,99,102,103};
        for(int i=0;i<map.length;i++) if(map[i]==e.getKeyCode()){
            if(e.getAction()==KeyEvent.ACTION_DOWN)keys|=1<<i;else keys&=~(1<<i);
            return true;
        }
        return super.dispatchKeyEvent(e);
    }
    @Override protected void onPause(){paused=true;keys=0;super.onPause();}
    @Override protected void onResume(){super.onResume();paused=false;}
    @Override protected void onDestroy(){epoch.incrementAndGet();super.onDestroy();}
}

