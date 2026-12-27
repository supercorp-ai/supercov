<?php
function a($b)
{
    $c = trim("a
b") . 'x
y';    return trim($c, "\\
") . trim("\\\
");
}
