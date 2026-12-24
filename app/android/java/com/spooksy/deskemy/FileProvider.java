package com.spooksy.deskemy;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import android.webkit.MimeTypeMap;
import java.io.File;
import java.io.FileNotFoundException;
import java.util.Locale;
import java.util.Set;

/**
 * Hands one of our files to another app, read-only. Not exported: an app can
 * only read a file whose URI Deskemy granted it.
 */
public final class FileProvider extends ContentProvider {
    static Uri uri(Context context, File file) {
        return new Uri.Builder()
                .scheme("content")
                .authority(context.getPackageName() + ".files")
                .path(file.getAbsolutePath())
                .build();
    }

    /** What a course's code comes in: Android knows few of these, and takes TypeScript for video. */
    private static final Set<String> TEXT = Set.of(
            "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "ipynb", "rs", "go", "java", "kt", "kts", "swift", "c", "h",
            "cpp", "hpp", "cc", "cs", "rb", "php", "pl", "lua", "r", "dart", "scala", "sh", "bash", "ps1", "bat",
            "sql", "json", "yml", "yaml", "toml", "ini", "cfg", "conf", "env", "properties", "gradle", "tf", "hcl",
            "css", "scss", "less", "vue", "svelte", "md", "markdown", "log", "srt", "vtt", "tex", "dockerfile");

    static String mime(String name) {
        int dot = name.lastIndexOf('.');
        String ext = dot < 0 ? "" : name.substring(dot + 1).toLowerCase(Locale.ROOT);
        if (TEXT.contains(ext)) {
            return "text/plain";
        }
        String type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext);
        return type == null ? "application/octet-stream" : type;
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (!"r".equals(mode)) {
            throw new FileNotFoundException("read-only");
        }
        return ParcelFileDescriptor.open(new File(uri.getPath()), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public String getType(Uri uri) {
        return mime(uri.getPath());
    }

    @Override
    public Cursor query(Uri uri, String[] projection, String selection, String[] args, String order) {
        File file = new File(uri.getPath());
        MatrixCursor cursor = new MatrixCursor(new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE});
        cursor.addRow(new Object[] {file.getName(), file.length()});
        return cursor;
    }

    @Override
    public Uri insert(Uri uri, ContentValues values) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int delete(Uri uri, String selection, String[] args) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int update(Uri uri, ContentValues values, String selection, String[] args) {
        throw new UnsupportedOperationException();
    }
}
