-- An empty parameter value is no value, so a stored empty value is removed.
-- Secret storage cannot hold an empty value: encryption refuses one.
DELETE FROM params WHERE value = '';
