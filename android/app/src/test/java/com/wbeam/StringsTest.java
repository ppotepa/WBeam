package com.wbeam;

import static org.junit.Assert.assertEquals;

import org.junit.Test;
import org.w3c.dom.Element;
import org.w3c.dom.NodeList;

import java.io.File;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

import javax.xml.parsers.DocumentBuilderFactory;

public class StringsTest {
    private static final Pattern PLACEHOLDER = Pattern.compile("%\\d+\\$[.\\d]*[a-z]");

    /** Each string with what it fills in; a missing or changed one crashes or shows English. */
    private static Map<String, List<String>> placeholders(String folder) throws Exception {
        NodeList nodes = DocumentBuilderFactory.newInstance().newDocumentBuilder()
                .parse(new File("src/main/res/" + folder + "/strings.xml")).getElementsByTagName("string");
        Map<String, List<String>> strings = new TreeMap<>();
        for (int i = 0; i < nodes.getLength(); i++) {
            Element element = (Element) nodes.item(i);
            List<String> found = new ArrayList<>();
            Matcher matcher = PLACEHOLDER.matcher(element.getTextContent());
            while (matcher.find()) {
                found.add(matcher.group());
            }
            Collections.sort(found);
            strings.put(element.getAttribute("name"), found);
        }
        return strings;
    }

    @Test public void everyTextExistsInPolishAndFillsInTheSame() throws Exception {
        assertEquals(placeholders("values"), placeholders("values-pl"));
    }
}
