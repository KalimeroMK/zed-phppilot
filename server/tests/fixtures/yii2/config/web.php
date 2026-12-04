<?php

return [
    'id' => 'yii2-fixture',
    'basePath' => dirname(__DIR__),
    'aliases' => [
        '@uploads' => '@app/web/uploads',
    ],
    'components' => [
        'db' => [
            'class' => 'yii\db\Connection',
        ],
        'customMailer' => [
            'class' => 'app\components\CustomMailer',
        ],
    ],
];
