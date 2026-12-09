package com.example.library;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/** A shelf of titles, kept in Java to try Code | Convert Java File to Kotlin File. */
public class Shelf {
    public static final int CAPACITY = 8;
    private static int created;

    private final String label;
    private final List<String> titles = new ArrayList<>();
    private final Map<String, Integer> loans = new HashMap<>();
    private String note;

    public Shelf(String label) {
        this.label = label;
        created++;
    }

    public String getLabel() {
        return label;
    }

    public boolean add(String title) {
        if (titles.size() >= CAPACITY || titles.contains(title)) {
            return false;
        }
        titles.add(title);
        return true;
    }

    public int lend(String title) {
        int count = loans.getOrDefault(title, 0) + 1;
        loans.put(title, count);
        return count;
    }

    public String find(String prefix) {
        for (String t : titles) {
            if (t.toLowerCase().startsWith(prefix.toLowerCase())) {
                return t;
            }
        }
        return null;
    }

    public double fill() {
        return titles.isEmpty() ? 0 : (double) titles.size() / CAPACITY;
    }

    public String describe() {
        StringBuilder sb = new StringBuilder(label);
        for (int i = 0; i < titles.size(); i++) {
            sb.append(i == 0 ? ": " : ", ").append(titles.get(i));
        }
        if (note != null) {
            sb.append(" (").append(note).append(")");
        }
        return sb.toString();
    }

    public void setNote(String note) {
        this.note = note;
    }

    public String size() {
        switch (titles.size()) {
            case 0:
                return "empty";
            case 1:
            case 2:
                return "small";
            default:
                return titles.size() >= CAPACITY ? "full" : "some";
        }
    }

    public List<String> sorted() {
        List<String> copy = new ArrayList<>(titles);
        copy.sort((a, b) -> a.compareToIgnoreCase(b));
        return copy;
    }

    public int totalLoans() {
        int total = 0;
        for (Map.Entry<String, Integer> e : loans.entrySet()) {
            total += e.getValue();
        }
        return total;
    }

    public static int created() {
        return created;
    }
}
